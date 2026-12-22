//! Font lookup. System fonts are used when present, with bundled Noto Sans as the last resort so
//! pages still render on a machine that has none of the document's fonts.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

use fontdb::{Database, Family, ID, Query, Source, Stretch, Style, Weight};
use skrifa::GlyphId;
use skrifa::font::glyph::bitmap::{BitmapGlyph, Pixels};

use super::Rect;
use super::image::ImageData;

const BUNDLED_FAMILY: &str = "Noto Sans";

/// Fonts that ship with Office but not with every system, and the closest common replacements.
/// The factor narrows or widens the replacement so lines break about where Office breaks them.
const SUBSTITUTES: &[(&str, &[(&str, f32)])] = &[
    (
        "calibri",
        &[
            ("Carlito", 1.0),
            ("Helvetica Neue", 0.91),
            ("Arial", 0.91),
            ("Liberation Sans", 0.91),
        ],
    ),
    (
        "calibri light",
        &[
            ("Carlito", 1.0),
            ("Helvetica Neue", 0.91),
            ("Arial", 0.91),
            ("Liberation Sans", 0.91),
        ],
    ),
    (
        "aptos",
        &[("Helvetica Neue", 0.98), ("Segoe UI", 1.0), ("Arial", 0.98)],
    ),
    (
        "aptos display",
        &[
            ("Helvetica Neue", 0.95),
            ("Segoe UI", 0.97),
            ("Arial", 0.95),
        ],
    ),
    (
        "aptos narrow",
        &[
            ("Arial Narrow", 1.05),
            ("Helvetica Neue", 0.88),
            ("Arial", 0.88),
        ],
    ),
    (
        "cambria",
        &[
            ("Caladea", 1.0),
            ("Georgia", 0.93),
            ("Times New Roman", 1.07),
            ("Liberation Serif", 1.07),
        ],
    ),
    (
        "arial",
        &[("Liberation Sans", 1.0), ("Helvetica", 1.0), ("Arimo", 1.0)],
    ),
    ("helvetica", &[("Arial", 1.0), ("Liberation Sans", 1.0)]),
    (
        "times new roman",
        &[("Liberation Serif", 1.0), ("Times", 1.0), ("Tinos", 1.0)],
    ),
    (
        "courier new",
        &[("Liberation Mono", 1.0), ("Courier", 1.0), ("Cousine", 1.0)],
    ),
    (
        "consolas",
        &[
            ("Menlo", 0.91),
            ("DejaVu Sans Mono", 0.91),
            ("Courier New", 0.91),
        ],
    ),
    ("segoe ui", &[("Helvetica Neue", 0.98), ("Arial", 0.98)]),
    ("century gothic", &[("Avenir", 1.0), ("Futura", 1.0)]),
    (
        "garamond",
        &[("EB Garamond", 1.0), ("Times New Roman", 0.95)],
    ),
    (
        "book antiqua",
        &[("Palatino", 1.0), ("Palatino Linotype", 1.0)],
    ),
    ("wingdings", &[("Zapf Dingbats", 1.0)]),
];

/// Families with wide character coverage, tried in order for characters a face lacks.
const FALLBACKS: &[&str] = &[
    "Helvetica Neue",
    "Segoe UI",
    "Arial",
    "Noto Sans",
    "DejaVu Sans",
    "Hiragino Sans",
    "Yu Gothic",
    "PingFang SC",
    "Microsoft YaHei",
    "Noto Sans CJK SC",
    "Apple SD Gothic Neo",
    "Malgun Gothic",
    "Geeza Pro",
    "Arial Hebrew",
    "Nirmala UI",
    "Kohinoor Devanagari",
    "Thonburi",
    "Leelawadee UI",
    "Apple Symbols",
    "Segoe UI Symbol",
    "Zapf Dingbats",
    "Apple Color Emoji",
    "Segoe UI Emoji",
    "Noto Color Emoji",
    "Arial Unicode MS",
];

pub(super) type FontBytes = Arc<dyn AsRef<[u8]> + Send + Sync>;

/// A loaded face plus the adjustments needed to stand in for what was asked for.
#[derive(Clone)]
pub struct Face {
    pub(crate) id: ID,
    pub(crate) font: skrifa::Font,
    /// The file and the font's number in it.
    pub(super) data: (FontBytes, u32),
    /// The family that was found, which can differ from the family requested.
    pub family: String,
    pub(crate) x_scale: f32,
    pub(crate) fake_bold: bool,
    pub(crate) fake_italic: bool,
}

impl std::fmt::Debug for Face {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Face")
            .field("family", &self.family)
            .field("x_scale", &self.x_scale)
            .finish_non_exhaustive()
    }
}

/// Distances from the baseline as fractions of the font size. Descent is positive.
#[derive(Debug, Clone, Copy)]
pub struct LineMetrics {
    pub ascent: f32,
    pub descent: f32,
    pub line_gap: f32,
}

impl Face {
    pub fn units_per_em(&self) -> f32 {
        f32::from(self.font.metrics().units_per_em.max(1))
    }

    /// Office measures lines with the Windows extents unless the font asks for the typographic
    /// ones.
    pub fn line_metrics(&self) -> LineMetrics {
        let m = self.font.metrics();
        let em = self.units_per_em();
        // The `LineBox` type is not exported, so read its fields where it is used.
        let hhea = m.hhea_line.map(|b| {
            let (up, down) = (b.ascender.to_f32(), b.descender.to_f32());
            (up, -down, b.line_gap.to_f32())
        });
        let typo = m.typo_line.filter(|_| m.use_typo_metrics).map(|b| {
            let (up, down) = (b.ascender.to_f32(), b.descender.to_f32());
            (up, -down, b.line_gap.to_f32())
        });
        let win = m
            .win_line
            .map(|w| (w.ascender.to_f32(), -w.descender.to_f32(), 0.0))
            .filter(|w| w.0 + w.1 > 0.0);
        let (ascent, descent, line_gap) = typo
            .or(hhea.filter(|h| h.0 + h.1 > 0.0))
            .or(win)
            .unwrap_or((em * 0.9, em * 0.25, 0.0));
        LineMetrics {
            ascent: ascent / em,
            descent: descent / em,
            line_gap: line_gap / em,
        }
    }

    /// Whether glyphs may be pictures, as in most emoji fonts.
    pub(crate) fn has_bitmaps(&self) -> bool {
        !self.font.bitmap_strikes().is_empty()
    }

    fn color_bitmap(&self, id: u32) -> Option<BitmapGlyph<'_>> {
        let glyph = self
            .font
            .bitmap_strikes()
            .select_bitmap(GlyphId::new(id), None)?;
        // Black and white strikes are for small screen text; the outlines look better.
        (!matches!(glyph.pixels(), Pixels::Mask(_))).then_some(glyph)
    }

    /// Where a glyph's picture goes, as fractions of the font size from the start of the baseline,
    /// with y down.
    fn bitmap_place(&self, glyph: &BitmapGlyph<'_>) -> Rect {
        let em = self.units_per_em();
        let ink = glyph.extents();
        Rect::new(
            ink.x_bearing / em,
            -ink.y_bearing / em,
            ink.width / em,
            ink.height / em,
        )
    }

    /// The picture for a glyph and its place.
    pub(crate) fn bitmap(&self, id: u32) -> Option<(ImageData, Rect)> {
        let glyph = self.color_bitmap(id)?;
        let image = match glyph.pixels() {
            Pixels::Png(bytes) => ImageData::decode(bytes).ok()?,
            Pixels::Bgra(pixels) => ImageData {
                width: pixels.width(),
                height: pixels.height(),
                rgba: pixels
                    .rows()
                    .flat_map(|row| row.as_chunks::<4>().0)
                    .flat_map(|&[b, g, r, a]| {
                        let straight = |c: u8| (u16::from(c) * 255 / u16::from(a.max(1))) as u8;
                        [straight(r), straight(g), straight(b), a]
                    })
                    .collect(),
            },
            Pixels::Mask(_) => return None,
        };
        Some((image, self.bitmap_place(&glyph)))
    }

    /// The advance of a glyph drawn as a picture, as a fraction of the font size. Emoji fonts give
    /// far more room than the picture needs.
    pub(crate) fn bitmap_advance(&self, id: u32) -> Option<f32> {
        let place = self.bitmap_place(&self.color_bitmap(id)?);
        Some(place.x.max(0.0) * 2.0 + place.w + 0.06)
    }

    pub fn has_char(&self, c: char) -> bool {
        self.font
            .charmap()
            .map_unicode(c)
            .is_some_and(|g| g.to_u32() != 0)
    }
}

type FaceKey = (String, bool, bool);

#[derive(Clone)]
struct Loaded {
    font: skrifa::Font,
    data: (FontBytes, u32),
}

#[derive(Default)]
struct Cache {
    fonts: HashMap<ID, Option<Loaded>>,
    faces: HashMap<FaceKey, Arc<Face>>,
    fallback: HashMap<(char, bool, bool), Option<Arc<Face>>>,
}

pub struct FontBook {
    db: Arc<Database>,
    cache: RwLock<Cache>,
}

static SHARED: LazyLock<FontBook> = LazyLock::new(FontBook::with_system_fonts);

impl FontBook {
    /// The process-wide book. The first call scans the system's fonts, so make it off the UI
    /// thread.
    pub fn shared() -> &'static Self {
        &SHARED
    }

    fn with_system_fonts() -> Self {
        let mut db = Database::new();
        db.load_system_fonts();
        // Office for Mac keeps its fonts inside each app instead of installing them.
        for app in ["Word", "Excel", "PowerPoint"] {
            let dir = format!("/Applications/Microsoft {app}.app/Contents/Resources/DFonts");
            if cfg!(target_os = "macos") && Path::new(&dir).is_dir() {
                db.load_fonts_dir(dir);
                break;
            }
        }
        Self::from_database(db)
    }

    pub(super) fn database(&self) -> Arc<Database> {
        self.db.clone()
    }

    /// Only the bundled faces, for output that is the same on every machine.
    pub fn bundled_only() -> Self {
        Self::from_database(Database::new())
    }

    fn from_database(mut db: Database) -> Self {
        for bytes in [
            ttf_noto_sans::REGULAR,
            ttf_noto_sans::BOLD,
            ttf_noto_sans::ITALIC,
            ttf_noto_sans::BOLD_ITALIC,
        ] {
            db.load_font_source(Source::Binary(Arc::new(bytes)));
        }
        Self {
            db: Arc::new(db),
            cache: RwLock::default(),
        }
    }

    fn query(&self, family: &str, bold: bool, italic: bool) -> Option<ID> {
        self.db.query(&Query {
            families: &[Family::Name(family)],
            weight: if bold { Weight::BOLD } else { Weight::NORMAL },
            stretch: Stretch::Normal,
            style: if italic { Style::Italic } else { Style::Normal },
        })
    }

    fn load(&self, cache: &mut Cache, id: ID) -> Option<Loaded> {
        cache
            .fonts
            .entry(id)
            .or_insert_with(|| {
                let (source, index) = self.db.face_source(id)?;
                let data: FontBytes = match source {
                    Source::Binary(data) | Source::SharedFile(_, data) => data,
                    Source::File(path) => {
                        let file = std::fs::File::open(path).ok()?;
                        // SAFETY: Installed font files are not rewritten in place. This is the same
                        // assumption every font loader on the system makes.
                        Arc::new(unsafe { memmap2::Mmap::map(&file) }.ok()?)
                    }
                };
                Some(Loaded {
                    font: skrifa::Font::new(data.clone(), index)?,
                    data: (data, index),
                })
            })
            .clone()
    }

    fn build(
        &self,
        cache: &mut Cache,
        id: ID,
        bold: bool,
        italic: bool,
        x_scale: f32,
    ) -> Option<Arc<Face>> {
        let Loaded { font, data } = self.load(cache, id)?;
        let info = self.db.face(id)?;
        Some(Arc::new(Face {
            id,
            font,
            data,
            family: info
                .families
                .first()
                .map(|f| f.0.clone())
                .unwrap_or_default(),
            x_scale,
            fake_bold: bold && info.weight.0 < 600,
            fake_italic: italic && info.style == Style::Normal,
        }))
    }

    /// The best face for `family`. Always succeeds because the bundled font is a last resort.
    pub fn face(&self, family: &str, bold: bool, italic: bool) -> Arc<Face> {
        let key = (family.trim().to_lowercase(), bold, italic);
        // Many threads read the few faces of a document.
        let cache = self.cache.read().unwrap_or_else(PoisonError::into_inner);
        if let Some(face) = cache.faces.get(&key) {
            return face.clone();
        }
        drop(cache);
        let mut cache = self.cache.write().unwrap_or_else(PoisonError::into_inner);
        let named = self
            .query(family.trim(), bold, italic)
            .and_then(|id| self.build(&mut cache, id, bold, italic, 1.0));
        let face = named
            .or_else(|| {
                let (_, options) = SUBSTITUTES.iter().find(|(name, _)| *name == key.0)?;
                options.iter().find_map(|(name, scale)| {
                    let id = self.query(name, bold, italic)?;
                    self.build(&mut cache, id, bold, italic, *scale)
                })
            })
            .or_else(|| {
                let serif = ["serif", "roman", "times", "georgia", "garamond", "minion"];
                let mono = ["mono", "code", "courier", "console"];
                let is = |words: &[&str]| words.iter().any(|w| key.0.contains(w));
                let family = if is(&mono) {
                    "Courier New"
                } else if is(&serif) && !key.0.contains("sans") {
                    "Times New Roman"
                } else {
                    "Arial"
                };
                let id = self.query(family, bold, italic)?;
                self.build(&mut cache, id, bold, italic, 1.0)
            })
            .or_else(|| {
                let id = self.query(BUNDLED_FAMILY, bold, italic)?;
                self.build(&mut cache, id, bold, italic, 1.0)
            })
            .expect("the bundled font always loads");
        cache.faces.insert(key, face.clone());
        face
    }

    /// A face that can draw `c`, for characters the chosen face lacks.
    pub fn fallback(&self, c: char, bold: bool, italic: bool) -> Option<Arc<Face>> {
        let cache = self.cache.read().unwrap_or_else(PoisonError::into_inner);
        if let Some(hit) = cache.fallback.get(&(c, bold, italic)) {
            return hit.clone();
        }
        drop(cache);
        let mut cache = self.cache.write().unwrap_or_else(PoisonError::into_inner);
        let has = |font: &skrifa::Font| {
            font.charmap()
                .map_unicode(c)
                .is_some_and(|g| g.to_u32() != 0)
        };
        let mut found = None;
        for family in FALLBACKS {
            if let Some(id) = self.query(family, bold, italic)
                && self.load(&mut cache, id).is_some_and(|l| has(&l.font))
            {
                found = Some(id);
                break;
            }
        }
        if found.is_none() && !c.is_control() {
            found = self.db.faces().map(|f| f.id).find(|id| {
                self.db
                    .with_face_data(*id, |data, index| {
                        skrifa::FontRef::from_index(data, index)
                            .ok()
                            .is_some_and(|font| {
                                skrifa::charmap::Charmap::new(&font)
                                    .map(c)
                                    .is_some_and(|g| g.to_u32() != 0)
                            })
                    })
                    .unwrap_or(false)
            });
        }
        let face = found.and_then(|id| self.build(&mut cache, id, bold, italic, 1.0));
        cache.fallback.insert((c, bold, italic), face.clone());
        face
    }

    /// Whether the exact family is installed, so callers can report substitutions.
    pub fn has_family(&self, family: &str) -> bool {
        self.query(family.trim(), false, false).is_some()
    }
}
