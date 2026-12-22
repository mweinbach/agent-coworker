//! Parts of a package that are compressed in pieces, so that a change compresses only its own piece.

use std::io::{Cursor, Seek, Write};

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use zip::{ZipArchive, ZipWriter};

/// Compressed text. Pieces that follow each other make up one compressed part.
#[derive(Debug, Clone, Default)]
pub struct Packed {
    deflated: Vec<u8>,
    crc: u32,
    len: usize,
}

impl Packed {
    /// Compresses a piece that does not depend on the ones before it.
    pub fn new(text: &[u8]) -> Self {
        Self::with(text, FlushCompress::Sync, Compression::default())
    }

    /// Takes less time but more memory, for text that will change again.
    pub fn quick(text: &[u8]) -> Self {
        Self::with(text, FlushCompress::Sync, Compression::fast())
    }

    fn with(text: &[u8], end: FlushCompress, level: Compression) -> Self {
        let mut out = Vec::with_capacity(text.len() / 5 + 64);
        let mut stream = Compress::new(level, false);
        loop {
            let done = stream.total_in() as usize;
            let is_full = out.len() == out.capacity();
            if is_full {
                out.reserve(out.capacity());
            }
            let status = stream.compress_vec(&text[done..], &mut out, end);
            // With room left in the output, everything was written.
            let has_all = stream.total_in() as usize == text.len() && out.len() < out.capacity();
            if has_all || matches!(status, Ok(Status::StreamEnd) | Err(_)) {
                break;
            }
        }
        // Many pieces are kept at a time.
        out.shrink_to_fit();
        Self {
            deflated: out,
            crc: crc32fast::hash(text),
            len: text.len(),
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    /// A whole part: some text, pieces, and the text after them.
    pub fn join<'p>(head: &str, pieces: impl Iterator<Item = &'p Self>, tail: &str) -> Self {
        let end = Self::with(
            tail.as_bytes(),
            FlushCompress::Finish,
            Compression::default(),
        );
        let mut all = Self::new(head.as_bytes());
        let mut crc = crc32fast::Hasher::new_with_initial_len(all.crc, all.len as u64);
        let mut add = |piece: &Self| {
            all.deflated.extend_from_slice(&piece.deflated);
            all.len += piece.len;
            let own = crc32fast::Hasher::new_with_initial_len(piece.crc, piece.len as u64);
            crc.combine(&own);
        };
        pieces.for_each(&mut add);
        add(&end);
        all.crc = crc.finalize();
        all
    }

    pub fn unpack(&self) -> Vec<u8> {
        // One byte more, so that the end of the stream is always reached.
        let mut out = Vec::with_capacity(self.len + 1);
        let mut stream = Decompress::new(false);
        let mut done = 0;
        while done < self.deflated.len() && out.len() < out.capacity() {
            let status =
                stream.decompress_vec(&self.deflated[done..], &mut out, FlushDecompress::None);
            let read = stream.total_in() as usize;
            if read == done || matches!(status, Ok(Status::StreamEnd) | Err(_)) {
                break;
            }
            done = read;
        }
        out
    }

    /// Adds the part to a package without compressing it again.
    pub fn write<W: Write + Seek>(
        &self,
        name: &str,
        writer: &mut ZipWriter<W>,
    ) -> Result<(), String> {
        // The zip library copies compressed parts only from another package.
        let short = |n: usize| u32::try_from(n).map_err(|_| "The workbook is too large.");
        let (packed, len) = (short(self.deflated.len())?, short(self.len)?);
        let name_len = u16::try_from(name.len()).map_err(|_| "A part's name is too long.")?;
        let mut common = Vec::new();
        // Version 2.0, UTF-8 names, deflated, on the first day a zip file can name.
        for field in [20u16, 1 << 11, 8, 0, 0x21] {
            common.extend(field.to_le_bytes());
        }
        for field in [self.crc, packed, len] {
            common.extend(field.to_le_bytes());
        }
        common.extend(name_len.to_le_bytes());
        common.extend([0; 2]);
        let mut zip = Vec::with_capacity(self.deflated.len() + 2 * name.len() + 128);
        zip.extend(b"PK\x03\x04");
        zip.extend(&common);
        zip.extend(name.as_bytes());
        zip.extend(&self.deflated);
        let list = short(zip.len())?;
        zip.extend(b"PK\x01\x02\x14\0");
        zip.extend(&common);
        zip.extend([0; 14]);
        zip.extend(name.as_bytes());
        let list_len = short(zip.len())? - list;
        zip.extend(b"PK\x05\x06\0\0\0\0\x01\0\x01\0");
        zip.extend(list_len.to_le_bytes());
        zip.extend(list.to_le_bytes());
        zip.extend([0; 2]);
        let failed = |e: zip::result::ZipError| format!("The file could not be written: {e}");
        let mut archive = ZipArchive::new(Cursor::new(zip)).map_err(failed)?;
        let entry = archive.by_index_raw(0).map_err(failed)?;
        writer.raw_copy_file(entry).map_err(failed)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;

    #[test]
    fn pieces_make_one_part_that_any_zip_reader_opens() {
        let mut seed = 1u64;
        let mut noise = |len: usize| -> String {
            let mut next = || {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(11);
                char::from(b' ' + (seed >> 40) as u8 % 90)
            };
            (0..len).map(|_| next()).collect()
        };
        for sizes in [vec![], vec![0], vec![1, 0, 70_000], vec![400_000, 3]] {
            let texts: Vec<String> = sizes.into_iter().map(&mut noise).collect();
            let pieces: Vec<Packed> = texts.iter().map(|t| Packed::new(t.as_bytes())).collect();
            for (text, piece) in texts.iter().zip(&pieces) {
                assert_eq!(piece.unpack(), text.as_bytes());
            }
            let whole = format!("<a>{}</a>", texts.concat());
            let part = Packed::join("<a>", pieces.iter(), "</a>");
            assert_eq!(part.unpack(), whole.as_bytes());
            let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
            part.write("xl/ä.xml", &mut writer).unwrap();
            let mut zip = ZipArchive::new(writer.finish().unwrap()).unwrap();
            let mut read = String::new();
            // Checks the checksum too.
            let mut entry = zip.by_name("xl/ä.xml").unwrap();
            entry.read_to_string(&mut read).unwrap();
            assert_eq!(read, whole);
        }
    }
}
