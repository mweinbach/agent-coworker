//! What layouts share, so that an edit lays out only what changed.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::render::fonts::FontBook;
use crate::render::image::ImageData;
use crate::render::text::{
    LineHeight, ParagraphLayout, ParagraphOptions, TextRun, TextStyle, layout_paragraph,
};

use super::super::content::{Block, Para, PieceKind, Table};
use super::text::Context;
use super::{Engine, LaidPara, LaidTable, Marks, each_para};

/// Layouts kept no matter whether they are in use.
const MAX_IDLE: usize = 20_000;
/// Decoded pictures, which can be large.
const MAX_IMAGES: usize = 48;
/// Blocks laid out at a time on several threads, and the fewest that are worth it.
const WAVE: usize = 512;
const FEW: usize = 32;

/// Layouts by what they were made from, and the last pass that used them. The block stays with its
/// layout, so no other block can have its address.
type Kept<T> = Mutex<HashMap<Key, (Arc<T>, u32)>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    block: usize,
    width: u32,
    /// Everything else that the layout depends on.
    rest: u64,
}

/// Layouts and pictures of a document, for all passes over it and all threads.
#[derive(Debug, Default)]
pub struct Cache {
    /// By content, for paragraphs that were read again and did not change.
    layouts: Mutex<HashMap<u64, (Arc<ParagraphLayout>, u32)>>,
    paras: Kept<LaidPara>,
    /// With what could not be drawn in the table.
    tables: Kept<(Arc<LaidTable>, Vec<String>)>,
    images: Mutex<Vec<Image>>,
    pass: AtomicU32,
}

/// A decoded picture, or `None` for one that cannot be read. The bytes it came from are its name.
#[derive(Debug)]
struct Image {
    from: Arc<[u8]>,
    part: String,
    image: Option<Arc<ImageData>>,
}

/// What is kept stays good when a thread that used it is gone.
fn lock<T>(kept: &Mutex<T>) -> MutexGuard<'_, T> {
    kept.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Cache {
    /// Starts a new pass and forgets layouts the last two passes did not use.
    pub fn start_pass(&self) {
        fn tidy<K, T>(kept: &Mutex<HashMap<K, (Arc<T>, u32)>>, pass: u32) {
            let mut kept = lock(kept);
            if kept.len() > MAX_IDLE {
                kept.retain(|_, l| pass.wrapping_sub(l.1) <= 2);
            }
        }
        let pass = self.pass.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        tidy(&self.layouts, pass);
        tidy(&self.paras, pass);
        tidy(&self.tables, pass);
    }

    fn pass(&self) -> u32 {
        self.pass.load(Ordering::Relaxed)
    }

    fn find<K: Hash + Eq, T>(
        &self,
        kept: &Mutex<HashMap<K, (Arc<T>, u32)>>,
        key: &K,
    ) -> Option<Arc<T>> {
        let mut kept = lock(kept);
        let found = kept.get_mut(key)?;
        found.1 = self.pass();
        Some(found.0.clone())
    }

    pub fn paragraph(
        &self,
        book: &FontBook,
        runs: &[TextRun],
        options: &ParagraphOptions,
    ) -> Arc<ParagraphLayout> {
        let mut hasher = DefaultHasher::new();
        for run in runs {
            run.text.hash(&mut hasher);
            hash_style(&run.style, &mut hasher);
            if let Some(o) = run.object {
                (o.id, o.width.to_bits(), o.height.to_bits()).hash(&mut hasher);
            }
        }
        for value in [
            options.width,
            options.indent,
            options.first_line_indent,
            options.indent_right,
            options.default_tab,
        ] {
            value.to_bits().hash(&mut hasher);
        }
        let (kind, value) = match options.line_height {
            LineHeight::Multiple(v) => (0u8, v),
            LineHeight::Exact(v) => (1, v),
            LineHeight::AtLeast(v) => (2, v),
        };
        (
            kind,
            value.to_bits(),
            options.align as u8,
            options.right_to_left,
        )
            .hash(&mut hasher);
        for tab in &options.tabs {
            (tab.position.to_bits(), tab.align as u8, tab.leader).hash(&mut hasher);
        }
        hash_style(&options.empty_style, &mut hasher);
        let key = hasher.finish();
        if let Some(done) = self.find(&self.layouts, &key) {
            return done;
        }
        let new = Arc::new(layout_paragraph(book, runs, options));
        lock(&self.layouts).insert(key, (new.clone(), self.pass()));
        new
    }

    /// The picture in a part, decoded by `read` when it is not here yet. `from` are the bytes the
    /// part is in.
    pub fn image(
        &self,
        part: &str,
        from: &Arc<[u8]>,
        read: impl FnOnce() -> Option<Arc<ImageData>>,
    ) -> Option<Arc<ImageData>> {
        let mut images = lock(&self.images);
        let same = |i: &Image| i.part == part && Arc::ptr_eq(&i.from, from);
        let found = match images.iter().position(same) {
            Some(index) => images.remove(index),
            None => {
                drop(images);
                let image = read();
                images = lock(&self.images);
                if images.len() >= MAX_IMAGES {
                    images.remove(0);
                }
                Image {
                    from: from.clone(),
                    part: part.to_owned(),
                    image,
                }
            }
        };
        let image = found.image.clone();
        images.push(found);
        image
    }
}

fn hash_style(style: &TextStyle, hasher: &mut DefaultHasher) {
    (&style.family, &style.east_asian_family, &style.link).hash(hasher);
    (style.size.to_bits(), style.bold, style.italic, style.color).hash(hasher);
    (
        style.underline,
        style.strike,
        style.highlight,
        style.kerning,
    )
        .hash(hasher);
    (
        style.baseline_shift.to_bits(),
        style.letter_spacing.to_bits(),
    )
        .hash(hasher);
}

/// The marks of the notes in a paragraph, which can change without the paragraph.
fn hash_marks(para: &Para, marks: &Marks, hasher: &mut DefaultHasher) {
    for piece in &para.pieces {
        let key = match &piece.kind {
            PieceKind::Footnote(id) => (true, id.clone()),
            PieceKind::Endnote(id) => (false, id.clone()),
            _ => continue,
        };
        marks.get(&key).hash(hasher);
    }
}

fn hash_context(context: &Context, hasher: &mut DefaultHasher) {
    (&context.page, &context.note, context.show_changes).hash(hasher);
    context.background.hash(hasher);
}

impl Engine<'_> {
    fn para_key(&self, para: &Arc<Para>, width: f32, context: &Context) -> Key {
        let mut hasher = DefaultHasher::new();
        hash_context(context, &mut hasher);
        hash_marks(para, &self.numbers, &mut hasher);
        Key {
            block: Arc::as_ptr(para).addr(),
            width: width.to_bits(),
            rest: hasher.finish(),
        }
    }

    fn table_key(&self, table: &Arc<Table>, width: f32, context: &Context) -> Key {
        let mut hasher = DefaultHasher::new();
        hash_context(context, &mut hasher);
        for cell in table.rows.iter().flat_map(|r| &r.cells) {
            each_para(&cell.blocks, &mut |p| {
                hash_marks(p, &self.numbers, &mut hasher);
            });
        }
        Key {
            block: Arc::as_ptr(table).addr(),
            width: width.to_bits(),
            rest: hasher.finish(),
        }
    }

    /// [`Engine::lay_para`] for a paragraph that stays in memory from one pass to the next.
    pub(super) fn kept_para(
        &mut self,
        para: &Arc<Para>,
        width: f32,
        context: &Context,
    ) -> Arc<LaidPara> {
        let key = self.para_key(para, width, context);
        if let Some(done) = self.cache.find(&self.cache.paras, &key) {
            return done;
        }
        let new = Arc::new(self.lay_para(para, width, context));
        lock(&self.cache.paras).insert(key, (new.clone(), self.cache.pass()));
        new
    }

    /// [`Engine::lay_table`] for a table that stays in memory from one pass to the next.
    pub(super) fn kept_table(
        &mut self,
        table: &Arc<Table>,
        width: f32,
        context: &Context,
    ) -> Arc<LaidTable> {
        let key = self.table_key(table, width, context);
        if let Some(done) = self.cache.find(&self.cache.tables, &key) {
            self.messages.extend(done.1.iter().cloned());
            return done.0.clone();
        }
        let before = std::mem::take(&mut self.messages);
        let new = Arc::new(self.lay_table(table, width, context));
        let messages = std::mem::replace(&mut self.messages, before);
        self.messages.extend(messages.iter().cloned());
        let entry = Arc::new((new.clone(), messages.into_iter().collect()));
        lock(&self.cache.tables).insert(key, (entry, self.cache.pass()));
        new
    }

    /// Lays out the next blocks on several threads when `index` is where a wave of them starts.
    pub(super) fn lay_ahead(
        &mut self,
        blocks: &[Block],
        index: usize,
        width: f32,
        context: &Context,
    ) {
        if !index.is_multiple_of(WAVE) {
            return;
        }
        let wave = &blocks[index..blocks.len().min(index + WAVE)];
        let missing: Vec<&Block> = wave
            .iter()
            .filter(|block| match block {
                Block::Para(p) => {
                    let key = self.para_key(p, width, context);
                    !lock(&self.cache.paras).contains_key(&key)
                }
                Block::Table(t) => {
                    let key = self.table_key(t, width, context);
                    !lock(&self.cache.tables).contains_key(&key)
                }
            })
            .collect();
        if missing.len() < FEW {
            return;
        }
        let parts: Vec<&[&Block]> = missing.chunks(FEW / 2).collect();
        crate::parallel::map(&parts, |part| {
            let mut engine = self.helper();
            for block in *part {
                match block {
                    Block::Para(p) => drop(engine.kept_para(p, width, context)),
                    Block::Table(t) => drop(engine.kept_table(t, width, context)),
                }
            }
        });
    }
}
