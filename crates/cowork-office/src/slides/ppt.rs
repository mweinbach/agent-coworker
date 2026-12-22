//! PowerPoint 97-2003 files: slide text, where it sits, and pictures.
//!
//! Formatting, shapes, and master artwork are not read.

use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::sync::Arc;

use crate::pptx::MAX_PPTX_SLIDES;
use crate::render::fonts::FontBook;
use crate::render::image::ImageData;
use crate::render::text::{ParagraphOptions, TextRun, TextStyle, layout_paragraph};
use crate::render::{Color, Op, Page, Rect};

const MAX_STREAM_BYTES: u64 = 256 * 1024 * 1024;
const MAX_DEPTH: usize = 24;
const MAX_RECORDS: usize = 400_000;
const MAX_EDITS: usize = 2_000;

const DOCUMENT_ATOM: u16 = 1001;
const SLIDE_PERSIST: u16 = 1011;
const DRAWING_GROUP: u16 = 1035;
const TEXT_HEADER: u16 = 3999;
const TEXT_CHARS: u16 = 4000;
const TEXT_BYTES: u16 = 4008;
const OUTLINE_REF: u16 = 3998;
const SLIDE_LIST: u16 = 4080;
const USER_EDIT: u16 = 4085;
const PERSIST_DIRECTORY: u16 = 6002;
const SHAPE: u16 = 0xf004;
const PICTURE_ENTRY: u16 = 0xf007;
const SHAPE_OPTIONS: u16 = 0xf00b;
const CHILD_ANCHOR: u16 = 0xf00f;
const CLIENT_ANCHOR: u16 = 0xf010;

pub fn is_compound_file(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1])
}

#[derive(Debug, Clone, Copy)]
struct Record<'a> {
    kind: u16,
    instance: u16,
    is_container: bool,
    data: &'a [u8],
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    let bytes = data.get(at..at.checked_add(2)?)?;
    Some(u16::from_le_bytes(bytes.try_into().ok()?))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

fn record_at(data: &[u8], at: usize) -> Option<(Record<'_>, usize)> {
    let head = u16_at(data, at)?;
    let length = u32_at(data, at + 4)? as usize;
    let start = at + 8;
    let end = start.checked_add(length)?.min(data.len());
    let record = Record {
        kind: u16_at(data, at + 2)?,
        instance: head >> 4,
        is_container: head & 0xf == 0xf,
        data: data.get(start..end)?,
    };
    Some((record, end))
}

fn children(data: &[u8]) -> impl Iterator<Item = Record<'_>> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let (record, end) = record_at(data, at)?;
        at = end;
        Some(record)
    })
}

/// Visits every record below `data`, parents first. `visit` returns whether to look inside.
fn walk<'a>(
    data: &'a [u8],
    depth: usize,
    budget: &mut usize,
    visit: &mut impl FnMut(Record<'a>) -> bool,
) {
    if depth > MAX_DEPTH {
        return;
    }
    for record in children(data) {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        if visit(record) && record.is_container {
            walk(record.data, depth + 1, budget, visit);
        }
    }
}

fn atom_text(record: Record<'_>) -> Option<String> {
    let text = match record.kind {
        TEXT_CHARS => {
            let (pairs, _) = record.data.as_chunks::<2>();
            let units: Vec<u16> = pairs.iter().map(|p| u16::from_le_bytes(*p)).collect();
            String::from_utf16_lossy(&units)
        }
        TEXT_BYTES => record.data.iter().map(|b| char::from(*b)).collect(),
        _ => return None,
    };
    Some(
        text.replace('\r', "\n")
            .replace('\u{b}', "\n")
            .trim_end()
            .to_owned(),
    )
}

#[derive(Debug, Clone)]
struct Block {
    is_title: bool,
    text: String,
    rect: Option<Rect>,
}

#[derive(Debug, Clone)]
struct LegacySlide {
    id: String,
    blocks: Vec<Block>,
    pictures: Vec<(usize, Rect)>,
}

#[derive(Clone)]
pub struct LegacyDeck {
    size: (f32, f32),
    slides: Vec<LegacySlide>,
    /// Each picture's place in `picture_data`.
    pictures: Vec<Option<usize>>,
    picture_data: Arc<[u8]>,
}

/// Title kinds in a text header.
fn is_title_kind(kind: u32) -> bool {
    matches!(kind, 0 | 6)
}

/// Lengths in the file are in 576ths of an inch.
fn points(value: f32) -> f32 {
    value / 8.0
}

impl LegacyDeck {
    pub fn open(bytes: &[u8]) -> Result<Self, String> {
        let broken = || "This PowerPoint 97-2003 file is damaged.".to_owned();
        let mut file = cfb::CompoundFile::open(Cursor::new(bytes)).map_err(|_| broken())?;
        let mut stream = |name: &str| -> Option<Vec<u8>> {
            let mut out = Vec::new();
            let stream = file.open_stream(name).ok()?;
            stream.take(MAX_STREAM_BYTES).read_to_end(&mut out).ok()?;
            Some(out)
        };
        if stream("/EncryptedPackage").is_some() {
            return Err(
                "This file is protected with a password. Remove the password in PowerPoint first."
                    .into(),
            );
        }
        let document = stream("/PowerPoint Document")
            .ok_or("This is not a PowerPoint file, or it is protected with a password.")?;
        let current = stream("/Current User").ok_or_else(broken)?;
        let picture_data: Arc<[u8]> = stream("/Pictures").unwrap_or_default().into();

        // Each save adds an edit that lists where changed records went. Newest first.
        let mut places: HashMap<u32, usize> = HashMap::new();
        let mut edit = u32_at(&current, 16).ok_or_else(broken)? as usize;
        let mut root = None;
        for _ in 0..MAX_EDITS {
            let Some((record, _)) = record_at(&document, edit) else {
                break;
            };
            if record.kind != USER_EDIT {
                break;
            }
            let field = |at| u32_at(record.data, at);
            root = root.or(field(16));
            let directory = field(12).ok_or_else(broken)? as usize;
            if let Some((list, _)) = record_at(&document, directory)
                && list.kind == PERSIST_DIRECTORY
            {
                let mut at = 0;
                while let Some(head) = u32_at(list.data, at) {
                    at += 4;
                    let (first, count) = (head & 0xf_ffff, head >> 20);
                    for i in 0..count {
                        let Some(place) = u32_at(list.data, at) else {
                            break;
                        };
                        at += 4;
                        places.entry(first + i).or_insert(place as usize);
                    }
                }
            }
            let previous = field(8).unwrap_or(0) as usize;
            if previous == 0 || previous >= edit {
                break;
            }
            edit = previous;
        }
        let find = |id: u32| record_at(&document, *places.get(&id)?).map(|r| r.0);
        let main = root.and_then(find).ok_or_else(broken)?;

        let mut deck = Self {
            size: (720.0, 540.0),
            slides: Vec::new(),
            pictures: Vec::new(),
            picture_data,
        };
        for record in children(main.data) {
            match record.kind {
                DOCUMENT_ATOM => {
                    if let (Some(w), Some(h)) = (u32_at(record.data, 0), u32_at(record.data, 4)) {
                        let side = |v: u32| points(v as f32).clamp(72.0, 4032.0);
                        deck.size = (side(w), side(h));
                    }
                }
                DRAWING_GROUP => {
                    let mut budget = MAX_RECORDS;
                    walk(record.data, 0, &mut budget, &mut |r| {
                        if r.kind == PICTURE_ENTRY {
                            deck.pictures
                                .push(u32_at(r.data, 28).map(|offset| offset as usize));
                        }
                        true
                    });
                }
                // The first list holds slides. The others hold masters and notes.
                SLIDE_LIST if record.instance == 0 => {
                    let mut outlines: Vec<Vec<Block>> = Vec::new();
                    let mut slides = Vec::new();
                    for item in children(record.data) {
                        match item.kind {
                            SLIDE_PERSIST => {
                                if slides.len() >= MAX_PPTX_SLIDES {
                                    return Err(format!(
                                        "The presentation has more than {MAX_PPTX_SLIDES} slides."
                                    ));
                                }
                                slides.push((
                                    u32_at(item.data, 0).unwrap_or(0),
                                    u32_at(item.data, 12).unwrap_or(0),
                                ));
                                outlines.push(Vec::new());
                            }
                            TEXT_HEADER => {
                                let kind = u32_at(item.data, 0).unwrap_or(4);
                                // Text without characters still takes a number.
                                if let Some(list) = outlines.last_mut() {
                                    list.push(Block {
                                        is_title: is_title_kind(kind),
                                        text: String::new(),
                                        rect: None,
                                    });
                                }
                            }
                            _ => {
                                if let (Some(text), Some(block)) = (
                                    atom_text(item),
                                    outlines.last_mut().and_then(|l| l.last_mut()),
                                ) {
                                    block.text = text;
                                }
                            }
                        }
                    }
                    for ((place, id), outline) in slides.into_iter().zip(outlines) {
                        deck.slides.push(read_slide(id, find(place), outline));
                    }
                }
                _ => {}
            }
        }
        Ok(deck)
    }

    pub fn len(&self) -> usize {
        self.slides.len()
    }

    pub fn id(&self, index: usize) -> String {
        self.slides[index].id.clone()
    }

    pub fn title(&self, index: usize) -> Option<String> {
        let blocks = &self.slides[index].blocks;
        blocks
            .iter()
            .find(|b| b.is_title)
            .or(blocks.first())
            .map(|b| b.text.clone())
    }

    /// The slide's text, one block per text box.
    pub fn text(&self, index: usize) -> Vec<&str> {
        self.slides[index]
            .blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect()
    }

    fn picture(&self, index: usize) -> Option<ImageData> {
        let offset = (*self.pictures.get(index.checked_sub(1)?)?)?;
        let (record, _) = record_at(&self.picture_data, offset)?;
        // One or two 16-byte checksums and a tag come before the picture itself.
        [17, 33]
            .into_iter()
            .filter_map(|skip| record.data.get(skip..))
            .find_map(|data| ImageData::decode(data).ok())
    }

    pub fn page(&self, index: usize) -> Page {
        let (w, h) = self.size;
        let mut page = Page::new(w, h);
        page.background = Color::WHITE;
        let slide = &self.slides[index];
        for (picture, rect) in &slide.pictures {
            if let Some(image) = self.picture(*picture) {
                page.ops.push(Op::Image {
                    image: Arc::new(image),
                    rect: *rect,
                    crop: None,
                    opacity: 1.0,
                });
            }
        }
        let mut y = h * 0.08;
        for block in &slide.blocks {
            let rect = block.rect.unwrap_or_else(|| {
                let height = if block.is_title { h * 0.15 } else { h * 0.3 };
                let rect = Rect::new(w * 0.06, y, w * 0.88, height);
                y += height;
                rect
            });
            draw_block(block, rect, &mut page.ops);
        }
        page
    }
}

fn draw_block(block: &Block, rect: Rect, out: &mut Vec<Op>) {
    let mut size = if block.is_title { 32.0 } else { 20.0 };
    let options = ParagraphOptions {
        width: (rect.w - 14.0).max(20.0),
        ..ParagraphOptions::default()
    };
    // The stored sizes are not read, so pick one that fits the box.
    let layout = loop {
        let style = TextStyle {
            family: "Arial".into(),
            size,
            ..TextStyle::default()
        };
        let runs = [TextRun::new(block.text.as_str(), style)];
        let layout = layout_paragraph(FontBook::shared(), &runs, &options);
        if layout.height <= rect.h || size <= 9.0 {
            break layout;
        }
        size -= 1.5;
    };
    layout.draw(rect.x + 7.0, rect.y + 3.0, out);
}

fn read_slide(id: u32, record: Option<Record<'_>>, outline: Vec<Block>) -> LegacySlide {
    let mut used = vec![false; outline.len()];
    let mut blocks = Vec::new();
    let mut pictures = Vec::new();
    let mut budget = MAX_RECORDS;
    if let Some(record) = record {
        walk(record.data, 0, &mut budget, &mut |r| {
            if r.kind != SHAPE {
                return true;
            }
            let mut rect = None;
            let mut text = None;
            let mut is_title = false;
            let mut picture = None;
            let mut inner = 10_000;
            walk(r.data, 0, &mut inner, &mut |part| {
                match part.kind {
                    CLIENT_ANCHOR => rect = anchor(part.data),
                    CHILD_ANCHOR => rect = child_anchor(part.data),
                    TEXT_HEADER => is_title = u32_at(part.data, 0).is_some_and(is_title_kind),
                    OUTLINE_REF => {
                        let index = u32_at(part.data, 0).unwrap_or(u32::MAX) as usize;
                        if let Some(block) = outline.get(index) {
                            used[index] = true;
                            is_title = block.is_title;
                            text = Some(block.text.clone());
                        }
                    }
                    TEXT_CHARS | TEXT_BYTES => text = atom_text(part),
                    SHAPE_OPTIONS => {
                        for i in 0..usize::from(part.instance) {
                            // Property 0x104 is the picture's number.
                            if u16_at(part.data, i * 6).is_some_and(|p| p & 0x3fff == 0x104) {
                                picture = u32_at(part.data, i * 6 + 2);
                            }
                        }
                    }
                    _ => {}
                }
                true
            });
            if let Some(text) = text.filter(|t| !t.trim().is_empty()) {
                blocks.push(Block {
                    is_title,
                    text,
                    rect,
                });
            }
            if let (Some(picture), Some(rect)) = (picture, rect) {
                pictures.push((picture as usize, rect));
            }
            false
        });
    }
    // Text the drawing does not place still belongs to the slide.
    let loose = outline
        .into_iter()
        .zip(used)
        .filter(|(block, used)| !used && !block.text.trim().is_empty())
        .map(|(block, _)| block);
    blocks.extend(loose);
    LegacySlide {
        id: format!("s{id}"),
        blocks,
        pictures,
    }
}

fn rect_of(left: f32, top: f32, right: f32, bottom: f32) -> Option<Rect> {
    (right > left && bottom > top).then(|| {
        Rect::new(
            points(left),
            points(top),
            points(right - left),
            points(bottom - top),
        )
    })
}

fn anchor(data: &[u8]) -> Option<Rect> {
    if data.len() >= 16 {
        let side = |at| u32_at(data, at).map(|v| v.cast_signed() as f32);
        return rect_of(side(4)?, side(0)?, side(8)?, side(12)?);
    }
    let side = |at| u16_at(data, at).map(|v| f32::from(v.cast_signed()));
    rect_of(side(2)?, side(0)?, side(4)?, side(6)?)
}

fn child_anchor(data: &[u8]) -> Option<Rect> {
    let side = |at| u32_at(data, at).map(|v| v.cast_signed() as f32);
    rect_of(side(0)?, side(4)?, side(8)?, side(12)?)
}
