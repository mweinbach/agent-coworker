//! Pictures and sounds, stored under their number in the file.

use std::collections::HashMap;
use std::io::Read as _;

use super::Book;
use super::look::Pictures;
use super::props::{Look, id};
use super::record::{Record, record_at};
use super::remarks::Remark;
use crate::render::image::ImageData;
use crate::render::{RasterPage, encode_png, pattern};
use crate::zip_guard::MAX_OOXML_ENTRY_BYTES;

const STORE: u16 = 0xf001;
const ENTRY: u16 = 0xf007;
const NO_PLACE: u32 = u32::MAX;
const MAX_PICTURES: usize = 100_000;

const EMF: u16 = 0xf01a;
const WMF: u16 = 0xf01b;
const PICT: u16 = 0xf01c;

const SOUND: u16 = 2022;
const SOUND_DATA: u16 = 2023;

/// A picture ready for a .pptx.
pub struct Stored {
    pub extension: &'static str,
    pub kind: &'static str,
    pub bytes: Vec<u8>,
}

/// The picture records of the file, by number from zero.
pub fn pictures<'a>(group: Record<'a>, stream: &'a [u8]) -> Vec<Option<Record<'a>>> {
    let Some(store) = group.children().find_map(|r| {
        if r.kind == STORE {
            Some(r)
        } else {
            r.child(STORE)
        }
    }) else {
        return Vec::new();
    };
    store
        .children()
        .take(MAX_PICTURES)
        .map(|entry| {
            if entry.kind != ENTRY {
                return is_picture(entry.kind).then_some(entry);
            }
            // The picture follows its description, or is in the stream for pictures.
            let name = usize::from(entry.u8(33).unwrap_or(0));
            let inner = record_at(entry.data, 36 + name).map(|(r, _)| r);
            inner.filter(|r| is_picture(r.kind)).or_else(|| {
                let place = entry.u32(28).filter(|p| *p != NO_PLACE)?;
                let (record, _) = record_at(stream, place as usize)?;
                is_picture(record.kind).then_some(record)
            })
        })
        .collect()
}

fn is_picture(kind: u16) -> bool {
    matches!(kind, 0xf018..=0xf117)
}

/// How many bytes of checksums come before the picture. Some pictures have two.
fn checksum_length(record: Record<'_>) -> usize {
    let has_two = matches!(
        record.instance,
        0x3d5 | 0x217 | 0x543 | 0x46b | 0x6e3 | 0x6e1 | 0x7a9 | 0x6e5
    );
    if has_two { 32 } else { 16 }
}

fn png_of(image: ImageData) -> Option<Stored> {
    let page = RasterPage {
        width: image.width,
        height: image.height,
        rgba: image.rgba,
    };
    Some(Stored {
        extension: "png",
        kind: "image/png",
        bytes: encode_png(&page).ok()?,
    })
}

pub fn read(record: Record<'_>) -> Option<Stored> {
    let skip = checksum_length(record);
    if matches!(record.kind, EMF | WMF | PICT) {
        return read_metafile(record, skip);
    }
    let bytes = record.data.get(skip + 1..)?;
    let (extension, kind) = match bytes {
        [0x89, b'P', b'N', b'G', ..] => ("png", "image/png"),
        [0xff, 0xd8, ..] => ("jpg", "image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => ("gif", "image/gif"),
        [b'I', b'I', b'*', 0, ..] | [b'M', b'M', 0, b'*', ..] => ("tiff", "image/tiff"),
        [b'B', b'M', ..] => ("bmp", "image/bmp"),
        // A bitmap without its file header.
        _ => return png_of(ImageData::decode_bitmap(bytes)?),
    };
    Some(Stored {
        extension,
        kind,
        bytes: bytes.to_vec(),
    })
}

fn read_metafile(record: Record<'_>, skip: usize) -> Option<Stored> {
    let header = Record {
        data: record.data.get(skip..)?,
        ..record
    };
    let packed = header.data.get(34..)?;
    let bytes = if header.u8(32)? == 0 {
        let mut out = Vec::new();
        flate2::read::ZlibDecoder::new(packed)
            .take(MAX_OOXML_ENTRY_BYTES as u64)
            .read_to_end(&mut out)
            .ok()?;
        out
    } else {
        packed.to_vec()
    };
    match record.kind {
        EMF => Some(Stored {
            extension: "emf",
            kind: "image/x-emf",
            bytes,
        }),
        WMF => {
            let edge = |i: usize| header.i32(4 + i * 4);
            let edges = [edge(0)?, edge(1)?, edge(2)?, edge(3)?];
            let width = header.i32(20)?;
            Some(Stored {
                extension: "wmf",
                kind: "image/x-wmf",
                bytes: with_size(bytes, edges, width),
            })
        }
        // Office no longer shows these, so they are drawn once and for all when that works.
        _ => ImageData::decode(&bytes)
            .ok()
            .and_then(png_of)
            .or(Some(Stored {
                extension: "pict",
                kind: "image/pict",
                bytes,
            })),
    }
}

/// A Windows metafile with the header that tells its size. `width` is in English Metric Units.
fn with_size(bytes: Vec<u8>, edges: [i32; 4], width: i32) -> Vec<u8> {
    const KEY: [u8; 4] = [0xd7, 0xcd, 0xc6, 0x9a];
    if bytes.starts_with(&KEY) {
        return bytes;
    }
    let units = f64::from(edges[2]) - f64::from(edges[0]);
    let inches = f64::from(width) / 914_400.0;
    let per_inch = if units > 0.0 && inches > 0.0 {
        (units / inches).round().clamp(1.0, 65_535.0) as u16
    } else {
        1_440
    };
    let mut head = Vec::with_capacity(22 + bytes.len());
    head.extend_from_slice(&KEY);
    head.extend_from_slice(&[0; 2]);
    for edge in edges {
        let edge = edge.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        head.extend_from_slice(&edge.to_le_bytes());
    }
    head.extend_from_slice(&per_inch.to_le_bytes());
    head.extend_from_slice(&[0; 4]);
    let check = head
        .as_chunks::<2>()
        .0
        .iter()
        .fold(0, |sum, pair| sum ^ u16::from_le_bytes(*pair));
    head.extend_from_slice(&check.to_le_bytes());
    head.extend_from_slice(&bytes);
    head
}

/// A sound that the file holds.
pub struct Sound<'a> {
    pub name: String,
    pub data: &'a [u8],
}

pub fn sounds(collection: Record<'_>) -> HashMap<u32, Sound<'_>> {
    collection
        .named(SOUND)
        .filter_map(|sound| {
            let number = sound.string(2)?.trim().parse().ok()?;
            let data = sound.child(SOUND_DATA)?.data;
            Some((
                number,
                Sound {
                    name: sound.string(0).unwrap_or_default(),
                    data,
                },
            ))
        })
        .collect()
}

impl Book<'_> {
    /// Links `owner` to a picture and returns the link's id. The first picture is number 1.
    pub fn picture(&self, owner: &str, number: u32) -> Option<String> {
        let record = (*self.pictures.get((number as usize).checked_sub(1)?)?)?;
        self.store(owner, record)
    }

    fn store(&self, owner: &str, record: Record<'_>) -> Option<String> {
        // Several numbers may stand for the same picture.
        let place = record.data.as_ptr() as usize;
        let known = self.stored.borrow().get(&place).cloned();
        let part = known.unwrap_or_else(|| {
            let part = read(record).and_then(|picture| {
                let name = format!(
                    "ppt/media/image{}.{}",
                    self.stored.borrow().len() + 1,
                    picture.extension
                );
                let mut parts = self.parts.borrow_mut();
                parts.add_media(&name, picture.kind, picture.bytes).ok()?;
                Some(name)
            });
            if part.is_none() {
                self.remarks.add(Remark::BrokenPictures);
            }
            self.stored.borrow_mut().insert(place, part.clone());
            part
        })?;
        Some(self.parts.borrow_mut().relate(owner, "image", &part))
    }

    pub fn bullet(&self, owner: &str, record: Record<'_>) -> Option<String> {
        self.store(owner, record)
    }

    /// Links `owner` to a sound and returns the link's id and the sound's name.
    pub fn sound(&self, owner: &str, number: u32) -> Option<(String, String)> {
        let sound = self.sounds.get(&number)?;
        let place = sound.data.as_ptr() as usize;
        let known = self.stored.borrow().get(&place).cloned();
        let part = known.unwrap_or_else(|| {
            let is_wave = sound.data.starts_with(b"RIFF");
            let part = is_wave
                .then(|| {
                    let name = format!("ppt/media/audio{}.wav", self.stored.borrow().len() + 1);
                    let mut parts = self.parts.borrow_mut();
                    parts
                        .add_media(&name, "audio/wav", sound.data.to_vec())
                        .ok()?;
                    Some(name)
                })
                .flatten();
            self.stored.borrow_mut().insert(place, part.clone());
            part
        })?;
        let name = if sound.name.is_empty() {
            "Sound".to_owned()
        } else {
            sound.name.clone()
        };
        Some((self.parts.borrow_mut().relate(owner, "audio", &part), name))
    }
}

/// The record of the picture that fills a shape, among the pictures of the file.
pub fn fill_record<'a>(pictures: &[Option<Record<'a>>], look: &Look<'_, 'a>) -> Option<Record<'a>> {
    if let Some(data) = look.data(id::FILL_PICTURE) {
        return record_at(data, 0).map(|(r, _)| r);
    }
    let number = look.get(id::FILL_PICTURE)? as usize;
    *pictures.get(number.checked_sub(1)?)?
}

/// The name of a two-color pattern whose picture this is.
pub fn pattern_of(record: Record<'_>) -> Option<&'static str> {
    let picture = read(record)?;
    let image = ImageData::decode(&picture.bytes).ok()?;
    if (image.width, image.height) != (8, 8) {
        return None;
    }
    let pixels = image.rgba.as_chunks::<4>().0;
    // Black stands for the foreground.
    let bits = std::array::from_fn(|i| pixels[i][0] < 128);
    pattern::closest(&bits)
}

impl Pictures for Book<'_> {
    fn fill_picture(&self, owner: &str, look: &Look<'_, '_>) -> Option<String> {
        self.store(owner, fill_record(&self.pictures, look)?)
    }

    fn pattern_name(&self, look: &Look<'_, '_>) -> Option<&'static str> {
        pattern_of(fill_record(&self.pictures, look)?)
    }
}
