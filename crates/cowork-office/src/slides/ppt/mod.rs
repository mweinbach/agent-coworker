//! PowerPoint 97-2003 files, turned into a .pptx in memory.
//!
//! The file is read once and written as the parts of a new presentation: masters with their
//! layouts and themes, slides with shapes and text that can be edited, notes, and the show's own
//! settings. Everything after that treats the result like any other deck. The old file is never
//! written.

pub(crate) mod art;
mod effects;
mod extras;
mod file;
pub(crate) mod geometry;
mod links;
pub(crate) mod look;
mod masters;
pub(crate) mod media;
mod motion;
mod objects;
mod parts;
pub(crate) mod props;
pub(crate) mod record;
mod remarks;
pub(crate) mod shape;
mod sheet;
mod show;
mod style;
mod table;
mod text;
mod timeline;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

use self::file::Source;
use self::links::Links;
use self::masters::{
    Footers, Look, Master, PRESENTATION, SLIDE_ATOM, background, color_override, colors, follows,
    footer_shapes, footers, other_levels, theme_source,
};
use self::media::Sound;
use self::objects::Object;
use self::parts::Parts;
use self::props::Props;
use self::record::{Record, record_at};
use self::remarks::{Remark, Remarks};
use self::shape::{Area, Drawing, Masters};
use self::sheet::{Role, Sheet};
use self::style::{Fonts, Levels, ThemeFont, levels_xml};
use self::text::{Body, NEWER_STYLE};
use super::deck::Deck;
use super::edit::{THEME_TYPE, TREE_HEAD, XMLNS};
use super::macros::{MACROS_LINK, MACROS_PART, MACROS_TYPE};
use crate::pptx::MAX_PPTX_SLIDES;

const TOO_LARGE: &str = "This presentation is too large to open.";
/// Shapes, paragraphs, and runs in the whole file.
const MAX_PIECES: usize = 1_000_000;

const ENVIRONMENT: u16 = 1010;
const FONTS: u16 = 2005;
const FONT: u16 = 4023;
const DRAWING_GROUP: u16 = 1035;
const OBJECTS: u16 = 1033;
const SOUNDS: u16 = 2020;
const INFO_LIST: u16 = 2000;
const TAGS: u16 = 5000;
const TAG: u16 = 5002;
const TAG_DATA: u16 = 5003;
const FOOTERS: u16 = 4057;
const LIST: u16 = 4080;
const LIST_ENTRY: u16 = 1011;
const MAIN_MASTER: u16 = 1016;
const SLIDE: u16 = 1006;

pub fn is_compound_file(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1])
}

/// The number of English Metric Units in a length of the file.
fn emu(units: i32) -> i64 {
    // 576 of them make an inch.
    (i64::from(units) * 3_175 + 1).div_euclid(2)
}

/// Settings that later versions added under a name of their own, such as `___PPT9`.
fn extension<'a>(owner: Record<'a>, name: &str) -> Option<Record<'a>> {
    owner
        .child(TAGS)?
        .named(TAG)
        .find(|tag| tag.string(0).as_deref() == Some(name))?
        .child(TAG_DATA)
}

/// What every slide of a file shares, and the presentation that is being written.
struct Book<'a> {
    source: &'a Source,
    /// Width and height of a slide.
    size: (i32, i32),
    fonts: Fonts,
    other: Levels,
    defaults: Props<'a>,
    pictures: Vec<Option<Record<'a>>>,
    bullets: HashMap<u16, Record<'a>>,
    sounds: HashMap<u32, Sound<'a>>,
    objects: HashMap<u32, Object>,
    links: Links,
    footers: Footers,
    remarks: Remarks,
    parts: RefCell<Parts>,
    /// Media that is already written, by its place in memory. `None` for what cannot be read.
    stored: RefCell<HashMap<usize, Option<String>>>,
    embedded: RefCell<HashMap<u32, String>>,
    pieces: Cell<usize>,
    next_layout: Cell<usize>,
    next_override: Cell<usize>,
    next_master_id: Cell<u32>,
}

impl Book<'_> {
    /// Counts pieces of the presentation. Says no when there are more than anyone could use.
    fn spend(&self, pieces: usize) -> bool {
        let left = self.pieces.get();
        self.pieces.set(left.saturating_sub(pieces));
        left > pieces
    }

    fn bullet_picture(&self, owner: &str, number: u16) -> Option<String> {
        self.bullet(owner, *self.bullets.get(&number)?)
    }

    /// Masters and layouts share one range of numbers.
    fn fresh_master_id(&self) -> u32 {
        let id = self.next_master_id.get();
        self.next_master_id.set(id + 1);
        id
    }
}

/// A slide or notes page in one of the file's lists.
struct Entry<'a> {
    place: u32,
    number: u32,
    outline: Vec<Body<'a>>,
}

fn entries<'a>(document: Record<'a>, list: u16) -> Result<Vec<Entry<'a>>, String> {
    let mut out: Vec<Entry<'a>> = Vec::new();
    let mut texts: Vec<Record<'a>> = Vec::new();
    let Some(list) = document.child_of(LIST, list) else {
        return Ok(out);
    };
    let close = |out: &mut Vec<Entry<'a>>, texts: &mut Vec<Record<'a>>| {
        if let Some(last) = out.last_mut() {
            last.outline = text::bodies(texts.drain(..));
        }
    };
    for record in list.children() {
        if record.kind != LIST_ENTRY {
            texts.push(record);
            continue;
        }
        close(&mut out, &mut texts);
        if out.len() >= MAX_PPTX_SLIDES {
            return Err(format!(
                "The presentation has more than {MAX_PPTX_SLIDES} slides."
            ));
        }
        out.push(Entry {
            place: record.u32(0).unwrap_or(0),
            number: record.u32(12).unwrap_or(0),
            outline: Vec::new(),
        });
    }
    close(&mut out, &mut texts);
    Ok(out)
}

/// Numbering of outline texts, by slide and place in its outline.
fn newer_outline(info: Option<Record<'_>>) -> HashMap<(u32, usize), Record<'_>> {
    let mut out = HashMap::new();
    let mut at = None;
    let list = info
        .and_then(|info| extension(info, "___PPT9"))
        .and_then(|tag| tag.child(4014));
    for record in list.into_iter().flat_map(|l| l.children()) {
        match record.kind {
            4015 => {
                at = record
                    .u32(0)
                    .map(|slide| (slide, usize::from(record.instance)))
            }
            NEWER_STYLE => {
                if let Some(at) = at.take() {
                    out.insert(at, record);
                }
            }
            _ => {}
        }
    }
    out
}

fn book<'a>(source: &'a Source, document: Record<'a>) -> Book<'a> {
    let atom = document.child(1001);
    let side = |at: usize, usual: i32| {
        let value = atom.and_then(|a| a.i32(at)).unwrap_or(usual);
        // From one inch to the most that a .pptx allows.
        value.clamp(576, 32_256)
    };
    let environment = document.child(ENVIRONMENT);
    let mut names = Vec::new();
    if let Some(fonts) = environment.and_then(|e| e.child(FONTS)) {
        for font in fonts.named(FONT) {
            let at = usize::from(font.instance);
            if at >= names.len() {
                names.resize(at + 1, String::new());
            }
            names[at] = record::utf16(font.data.get(..64).unwrap_or(font.data));
        }
    }
    let group = document.child(DRAWING_GROUP);
    let mut defaults = Props::default();
    if let Some(table) = group.and_then(|g| g.child(0xf000)?.child(0xf00b)) {
        defaults.read(table);
    }
    let info = document.child(INFO_LIST);
    let bullets = info
        .and_then(|info| extension(info, "___PPT9"))
        .and_then(|tag| tag.child(2040))
        .into_iter()
        .flat_map(|list| list.named(2041))
        .filter_map(|item| Some((item.instance, record_at(item.data, 2)?.0)))
        .collect();
    let list = document.child(OBJECTS);
    Book {
        source,
        size: (side(0, 5_760), side(4, 4_320)),
        fonts: Fonts { names },
        other: other_levels(environment),
        defaults,
        pictures: group
            .map(|g| media::pictures(g, &source.pictures))
            .unwrap_or_default(),
        bullets,
        sounds: document
            .child(SOUNDS)
            .map(media::sounds)
            .unwrap_or_default(),
        objects: list.map(objects::read).unwrap_or_default(),
        links: list.map(Links::read).unwrap_or_default(),
        footers: document
            .child_of(FOOTERS, 3)
            .map(footers)
            .unwrap_or_default(),
        remarks: Remarks::default(),
        parts: RefCell::default(),
        stored: RefCell::default(),
        embedded: RefCell::default(),
        pieces: Cell::new(MAX_PIECES),
        next_layout: Cell::new(1),
        next_override: Cell::new(1),
        next_master_id: Cell::new(0x8000_0000),
    }
}

/// The masters, and which one each number stands for.
struct AllMasters<'a> {
    list: Vec<Master<'a>>,
    numbers: HashMap<u32, (usize, Option<usize>)>,
}

impl<'a> AllMasters<'a> {
    fn read(book: &Book<'a>, document: Record<'a>) -> Result<Self, String> {
        let mut out = Self {
            list: Vec::new(),
            numbers: HashMap::new(),
        };
        let mut titles = Vec::new();
        for entry in entries(document, 1)? {
            let Some(record) = book.source.object(entry.place) else {
                continue;
            };
            match record.kind {
                MAIN_MASTER => {
                    let at = out.list.len();
                    out.list.push(Master::read(book, record, at + 1));
                    out.numbers.insert(entry.number, (at, None));
                }
                SLIDE => titles.push((entry.number, record)),
                _ => {}
            }
        }
        for (number, record) in titles {
            let main = record.child(SLIDE_ATOM).and_then(|a| a.u32(12));
            if let Some((at, None)) = main.and_then(|m| out.numbers.get(&m)).copied() {
                let title = out.list[at].add_title(book, record);
                out.numbers.insert(number, (at, Some(title)));
            }
        }
        if out.list.is_empty() {
            // Without a master there is still something to stand on.
            let nothing = Record {
                kind: MAIN_MASTER,
                instance: 0,
                data: &[],
            };
            out.list.push(Master::read(book, nothing, 1));
        }
        Ok(out)
    }
}

/// A presentation in the new format, and what did not come along.
pub struct Converted {
    pub deck: Deck,
    pub notes: Vec<String>,
}

pub fn convert(bytes: &[u8]) -> Result<Converted, String> {
    let source = Source::open(bytes)?;
    let document = source
        .document()
        .ok_or("This PowerPoint 97-2003 file is damaged.")?;
    let mut book = book(&source, document);
    let macros = match source.macros() {
        Some(Err(())) => {
            book.remarks.add(Remark::DamagedMacros);
            None
        }
        Some(Ok(project)) => {
            if crate::vba::is_signed(bytes) {
                book.remarks.add(Remark::SignedMacros);
            }
            Some(project)
        }
        None => None,
    };
    book.links.has_macros = macros.is_some();
    let slides = entries(document, 0)?;
    book.links.slides = slides
        .iter()
        .enumerate()
        .map(|(i, slide)| (slide.number, format!("ppt/slides/slide{}.xml", i + 1)))
        .collect();
    let shows = show::custom_shows(document);
    book.links.shows = shows.iter().map(|s| s.name.clone()).collect();
    let book = &book;
    let masters = AllMasters::read(book, document)?;

    let newer = newer_outline(document.child(INFO_LIST));
    let mut pages = Vec::new();
    let mut authors = extras::Authors::default();
    for (i, mut entry) in slides.into_iter().enumerate() {
        for (at, body) in entry.outline.iter_mut().enumerate() {
            body.newer = newer.get(&(entry.number, at)).copied();
        }
        let part = format!("ppt/slides/slide{}.xml", i + 1);
        let record = source.object(entry.place).filter(|r| r.kind == SLIDE);
        let number = i + first_number(document);
        let notes = write_slide(book, &masters, document, &entry, record, &part, number)?;
        if let Some(record) = record {
            extras::comments(book, record, &part, i + 1, &mut authors)?;
        }
        pages.push(Page {
            number: entry.number,
            part,
            notes,
        });
        if book.pieces.get() == 0 {
            return Err(TOO_LARGE.into());
        }
    }
    let has_notes = write_notes(book, document, &masters.list[0], &pages)?;
    for (i, master) in masters.list.iter().enumerate() {
        master.finish(book, i + 1)?;
    }
    authors.finish(book)?;
    write_main(book, document, &masters, &pages, has_notes, &shows, macros)?;
    extras::properties(book)?;
    if book.pieces.get() == 0 {
        return Err(TOO_LARGE.into());
    }
    let package = book.parts.take().finish()?;
    Ok(Converted {
        deck: Deck::of(package)?,
        notes: book.remarks.list(),
    })
}

/// A slide that is written.
struct Page {
    number: u32,
    part: String,
    /// The number of its notes page, or 0.
    notes: u32,
}

/// Writes one slide, which people see as `number`, and returns the number of its notes page.
fn write_slide<'a>(
    book: &Book<'a>,
    masters: &AllMasters<'a>,
    document: Record<'a>,
    entry: &Entry<'a>,
    record: Option<Record<'a>>,
    part: &str,
    number: usize,
) -> Result<u32, String> {
    let atom = record.and_then(|r| r.child(SLIDE_ATOM));
    let field = |at: usize| atom.and_then(|a| a.u32(at)).unwrap_or(0);
    let (main, title) = masters
        .numbers
        .get(&field(12))
        .copied()
        .unwrap_or((0, None));
    let master = &masters.list[main];
    let look = title.map_or(Look::Arrangement(field(0)), Look::Title);
    let layout = master.layout(book, look)?;
    let takes = record.map_or_else(|| follows(document), follows);

    let drawing = record
        .map(|r| Drawing::read(r, &|n| book.spend(n)))
        .unwrap_or_default();
    let own_footers = record.and_then(|r| r.child(FOOTERS)).map(footers);
    let mut on = own_footers.unwrap_or_else(|| book.footers.clone());
    on.text.number = Some(number);
    let sheet = Sheet::new(
        book,
        part,
        Role::Slide,
        &drawing,
        master.masters(book, look),
        master.styles_of(look),
        &layout.slots,
        &entry.outline,
        on.text.clone(),
    );
    let mut shapes = sheet.tree(&drawing.items);
    shapes.push_str(&sheet.loose_text(Area::new(0, 0, book.size.0, book.size.1)));
    let hides_footers = layout.is_title && omits_title_footers(document);
    if takes.objects && !hides_footers {
        shapes.push_str(&footer_shapes(&sheet, master, look, &on));
    }
    let background = if takes.background {
        String::new()
    } else {
        background(&sheet, &drawing)
    };
    let from_master = master.colors_of(look);
    let own = record.and_then(colors).filter(|_| !takes.colors);
    let map = color_override(book, part, &own.unwrap_or(*from_master), &master.colors)?;
    let settings = record
        .map(|r| show::settings(book, &sheet, &drawing, r))
        .unwrap_or_default();

    let mut attrs = String::new();
    if !takes.objects {
        attrs.push_str(r#" showMasterSp="0""#);
    }
    if settings.is_hidden {
        attrs.push_str(r#" show="0""#);
    }
    let source = format!(
        r#"<p:sld {XMLNS}{attrs}><p:cSld>{background}<p:spTree>{TREE_HEAD}{shapes}</p:spTree></p:cSld>{map}{}</p:sld>"#,
        settings.xml
    );
    let mut parts = book.parts.borrow_mut();
    parts.add(
        part,
        &format!("{PRESENTATION}.slide+xml"),
        source.into_bytes(),
    )?;
    parts.relate(part, "slideLayout", &layout.part);
    Ok(field(16))
}

fn first_number(document: Record<'_>) -> usize {
    let stored = document.child(1001).and_then(|a| a.u16(32));
    stored.unwrap_or(1).min(9_999).into()
}

fn omits_title_footers(document: Record<'_>) -> bool {
    document.child(1001).and_then(|a| a.u8(37)) == Some(1)
}

const NOTES: u16 = 1008;
const NOTES_ATOM: u16 = 1009;

/// Writes the notes pages and their master. Says whether there are any.
fn write_notes<'a>(
    book: &Book<'a>,
    document: Record<'a>,
    first: &Master<'a>,
    pages: &[Page],
) -> Result<bool, String> {
    const MASTER: &str = "ppt/notesMasters/notesMaster1.xml";
    let by_number: BTreeMap<u32, Record<'a>> = entries(document, 2)?
        .iter()
        .filter_map(|e| Some((e.number, book.source.object(e.place)?)))
        .filter(|(_, r)| r.kind == NOTES)
        .collect();
    let wanted: Vec<(&Page, Record<'a>)> = pages
        .iter()
        .filter_map(|page| {
            let own = by_number.get(&page.notes);
            // Some writers only say it the other way around.
            let found = own.or_else(|| {
                by_number.values().find(|r| {
                    let slide = r.child(NOTES_ATOM).and_then(|a| a.u32(0));
                    slide == Some(page.number)
                })
            });
            Some((page, *found?))
        })
        .collect();
    if wanted.is_empty() {
        return Ok(false);
    }
    let place = document.child(1001).and_then(|a| a.u32(24)).unwrap_or(0);
    let master = book.source.object(place).filter(|r| r.kind == NOTES);
    let drawing = master
        .map(|r| Drawing::read(r, &|n| book.spend(n)))
        .unwrap_or_default();
    let on = document
        .child_of(FOOTERS, 4)
        .map(footers)
        .unwrap_or_default();
    let write = |part: &str, role: Role, drawing: &Drawing<'a>, above: &Drawing<'a>| {
        let sheet = Sheet::new(
            book,
            part,
            role,
            drawing,
            Masters::of(&[above], &book.defaults),
            &first.styles,
            &[],
            &[],
            on.text.clone(),
        );
        sheet.tree(&drawing.items)
    };
    let shapes = write(MASTER, Role::NotesMaster, &drawing, &drawing);
    let style = levels_xml(
        first.styles.of(2),
        None,
        &book.fonts,
        ThemeFont::default(),
        &|_| None,
    );
    let source = masters::notes_master_source(&shapes, &style);
    {
        let mut parts = book.parts.borrow_mut();
        let kind = format!("{PRESENTATION}.notesMaster+xml");
        parts.add(MASTER, &kind, source.into_bytes())?;
        let theme = "ppt/theme/themeNotes1.xml";
        let own = master.and_then(colors).unwrap_or(first.colors);
        let source = theme_source(book, &own, Some(0), Some(0));
        parts.add(theme, THEME_TYPE, source.into_bytes())?;
        parts.relate(MASTER, "theme", theme);
    }
    for (i, (page, record)) in wanted.into_iter().enumerate() {
        let part = format!("ppt/notesSlides/notesSlide{}.xml", i + 1);
        let own = Drawing::read(record, &|n| book.spend(n));
        let shapes = write(&part, Role::Notes, &own, &drawing);
        let source = format!(
            r#"<p:notes {XMLNS}><p:cSld><p:spTree>{TREE_HEAD}{shapes}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:notes>"#
        );
        let mut parts = book.parts.borrow_mut();
        let kind = format!("{PRESENTATION}.notesSlide+xml");
        parts.add(&part, &kind, source.into_bytes())?;
        parts.relate(&part, "notesMaster", MASTER);
        parts.relate(&part, "slide", &page.part);
        parts.relate(&page.part, "notesSlide", &part);
    }
    Ok(true)
}

fn write_main(
    book: &Book<'_>,
    document: Record<'_>,
    masters: &AllMasters<'_>,
    pages: &[Page],
    has_notes: bool,
    shows: &[show::CustomShow],
    macros: Option<Vec<u8>>,
) -> Result<(), String> {
    const MAIN: &str = "ppt/presentation.xml";
    let atom = document.child(1001);
    let mut parts = book.parts.borrow_mut();
    let mut out = String::new();
    let mut attrs = String::new();
    let first = first_number(document);
    if first != 1 {
        let _ = write!(attrs, r#" firstSlideNum="{first}""#);
    }
    if omits_title_footers(document) {
        attrs.push_str(r#" showSpecialPlsOnTitleSld="0""#);
    }
    if atom.and_then(|a| a.u8(38)) == Some(1) {
        attrs.push_str(r#" rtl="1""#);
    }
    let _ = write!(
        out,
        r#"<p:presentation {XMLNS}{attrs} saveSubsetFonts="1"><p:sldMasterIdLst>"#
    );
    for master in &masters.list {
        let rel = parts.relate(MAIN, "slideMaster", &master.part);
        let _ = write!(
            out,
            r#"<p:sldMasterId id="{}" r:id="{rel}"/>"#,
            book.fresh_master_id()
        );
    }
    out.push_str("</p:sldMasterIdLst>");
    if has_notes {
        let rel = parts.relate(MAIN, "notesMaster", "ppt/notesMasters/notesMaster1.xml");
        let _ = write!(
            out,
            r#"<p:notesMasterIdLst><p:notesMasterId r:id="{rel}"/></p:notesMasterIdLst>"#
        );
    }
    out.push_str("<p:sldIdLst>");
    // Slides keep their numbers where a .pptx allows them.
    let mut taken = HashSet::new();
    let mut rels = HashMap::new();
    let mut spare = 1_000_000_000;
    for page in pages {
        let rel = parts.relate(MAIN, "slide", &page.part);
        let mut id = page.number;
        while !(256..0x8000_0000).contains(&id) || !taken.insert(id) {
            spare += 1;
            id = spare;
        }
        let _ = write!(out, r#"<p:sldId id="{id}" r:id="{rel}"/>"#);
        rels.insert(page.number, rel);
    }
    let notes = |at: usize, usual: i32| {
        emu(atom
            .and_then(|a| a.i32(at))
            .unwrap_or(usual)
            .clamp(576, 32_256))
    };
    let _ = write!(
        out,
        r#"</p:sldIdLst><p:sldSz cx="{}" cy="{}"/><p:notesSz cx="{}" cy="{}"/>{}<p:defaultTextStyle>{}</p:defaultTextStyle></p:presentation>"#,
        emu(book.size.0),
        emu(book.size.1),
        notes(8, 4_320),
        notes(12, 5_760),
        show::custom_shows_xml(shows, &rels),
        levels_xml(
            &book.other,
            None,
            &book.fonts,
            ThemeFont::default(),
            &|_| None
        )
    );
    let kind = match macros {
        Some(project) => {
            parts.add(MACROS_PART, MACROS_TYPE, project)?;
            parts.relate(MAIN, MACROS_LINK, MACROS_PART);
            "application/vnd.ms-powerpoint.presentation.macroEnabled.main+xml".to_owned()
        }
        None => format!("{PRESENTATION}.presentation.main+xml"),
    };
    parts.add(MAIN, &kind, out.into_bytes())?;
    parts.relate(MAIN, "theme", "ppt/theme/theme1.xml");
    parts.relate("", "officeDocument", MAIN);
    show::write_settings(document, shows, &mut parts, MAIN)
}
