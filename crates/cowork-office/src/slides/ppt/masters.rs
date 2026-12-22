//! Masters with their themes and text styles, and the layouts that slides use.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::rc::Rc;

use super::look::{Fill, fill};
use super::motion::timing;
use super::props::Color;
use super::record::Record;
use super::shape::{Area, Drawing, Masters, Shape};
use super::sheet::{Place, Role, Sheet, footer_place, plain_frame};
use super::style::{
    Level, Levels, ThemeFont, levels_xml, read_master_style, read_newer_master_style, read_ruler,
};
use super::text::{Body, FieldText, OTHER, field_xml, own_body};
use super::{Book, extension};
use crate::slides::edit::{THEME_TYPE, TREE_HEAD, XMLNS};
use crate::slides::themes::theme_xml;
use crate::slides::xml::escape;

const TEXT_STYLE: u16 = 4003;
const NEWER_TEXT_STYLE: u16 = 4013;
const COLOR_SCHEME: u16 = 2032;
pub const SLIDE_ATOM: u16 = 1007;
const RULER: u16 = 4006;

pub const PRESENTATION: &str = "application/vnd.openxmlformats-officedocument.presentationml";
const COLOR_MAP: &str = r#"bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink""#;

const TITLE: u16 = 0;
const BODY: u16 = 1;
const NOTES: u16 = 2;
const CENTER_BODY: u16 = 5;
const CENTER_TITLE: u16 = 6;
const HALF_BODY: u16 = 7;
const QUARTER_BODY: u16 = 8;

/// The text settings of a master for each kind of text.
#[derive(Clone)]
pub struct Styles {
    kinds: Vec<Levels>,
    /// What titles and texts on layouts start from: the main master's settings.
    title: Levels,
    body: Levels,
}

impl Styles {
    pub fn new(other: &Levels) -> Self {
        Self {
            kinds: vec![other.clone(); 9],
            title: other.clone(),
            body: other.clone(),
        }
    }

    /// Puts the settings of a master on top. A title master keeps the main master's as its base.
    fn read(&mut self, master: Record<'_>, is_main: bool) {
        let atoms: Vec<Record<'_>> = master.named(TEXT_STYLE).collect();
        let newer: Vec<Record<'_>> = extension(master, "___PPT9")
            .map(|tag| tag.named(NEWER_TEXT_STYLE).collect())
            .unwrap_or_default();
        for kind in [
            TITLE,
            BODY,
            NOTES,
            CENTER_BODY,
            CENTER_TITLE,
            HALF_BODY,
            QUARTER_BODY,
        ] {
            let source = match kind {
                CENTER_TITLE => Some(TITLE),
                CENTER_BODY | HALF_BODY | QUARTER_BODY => Some(BODY),
                _ => None,
            };
            if let Some(source) = source.filter(|_| is_main) {
                self.kinds[usize::from(kind)] = self.kinds[usize::from(source)].clone();
            }
            let levels = &mut self.kinds[usize::from(kind)];
            for atom in atoms.iter().filter(|a| a.instance == kind) {
                read_master_style(*atom, levels, source.is_some() || !is_main);
            }
            for atom in newer.iter().filter(|a| a.instance == kind) {
                read_newer_master_style(*atom, levels);
            }
        }
        if is_main {
            self.title = self.of(TITLE).clone();
            self.body = self.of(BODY).clone();
        }
    }

    pub fn of(&self, kind: u16) -> &Levels {
        &self.kinds[usize::from(kind).min(8)]
    }

    pub fn of_place(&self, role: Role, place: &Place) -> &Levels {
        if place.is_title() {
            &self.title
        } else if place.is_footer() {
            self.of(OTHER)
        } else if matches!(role, Role::Notes | Role::NotesMaster) {
            self.of(NOTES)
        } else {
            &self.body
        }
    }
}

/// The eight colors of a scheme.
pub type Colors = [[u8; 3]; 8];

pub fn colors(slide: Record<'_>) -> Option<Colors> {
    let atom = slide.child_of(COLOR_SCHEME, 1)?;
    let mut out = [[0; 3]; 8];
    for (i, color) in out.iter_mut().enumerate() {
        *color = atom.data.get(i * 4..i * 4 + 3)?.try_into().ok()?;
    }
    Some(out)
}

fn mix([r, g, b]: [u8; 3], other: u8, share: u32) -> [u8; 3] {
    let one = |c: u8| ((u32::from(c) * (100 - share) + u32::from(other) * share) / 100) as u8;
    [one(r), one(g), one(b)]
}

/// The colors in the order a theme lists them. The old format has only two accents, so the rest
/// are made from the colors that old charts used.
fn theme_colors(c: &Colors) -> [String; 12] {
    let accent = |i: usize| c[i];
    [
        c[1],
        c[0],
        c[3],
        c[2],
        accent(4),
        accent(5),
        c[6],
        c[7],
        mix(accent(4), 0xff, 45),
        mix(accent(5), 0x00, 25),
        c[6],
        c[7],
    ]
    .map(|[r, g, b]| format!("{r:02X}{g:02X}{b:02X}"))
}

fn scheme_xml(colors: &Colors) -> String {
    let slots = crate::slides::theme::COLOR_SLOTS;
    let list: String = slots
        .iter()
        .zip(theme_colors(colors))
        .map(|(slot, hex)| format!(r#"<a:{slot}><a:srgbClr val="{hex}"/></a:{slot}>"#))
        .collect();
    format!(r#"<a:clrScheme name="Slide">{list}</a:clrScheme>"#)
}

/// A placeholder of a layout.
pub struct Slot {
    pub place: Place,
    pub area: Area,
    /// The text settings that slides start from.
    pub levels: Levels,
}

pub struct Layout {
    pub part: String,
    pub slots: Vec<Slot>,
    pub is_title: bool,
}

/// A title master: a second look for title slides.
pub struct TitleMaster<'a> {
    pub drawing: Drawing<'a>,
    record: Record<'a>,
    pub styles: Styles,
    pub colors: Colors,
}

pub struct Master<'a> {
    record: Record<'a>,
    pub part: String,
    pub drawing: Drawing<'a>,
    pub styles: Styles,
    pub colors: Colors,
    pub titles: Vec<TitleMaster<'a>>,
    layouts: RefCell<BTreeMap<u32, Rc<Layout>>>,
}

/// Which look a slide has: a slide's own arrangement, or a title master.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Arrangement(u32),
    Title(usize),
}

/// The bits of a slide that say what it takes from its master.
#[derive(Debug, Clone, Copy)]
pub struct Follows {
    pub objects: bool,
    pub colors: bool,
    pub background: bool,
}

pub fn follows(slide: Record<'_>) -> Follows {
    let flags = slide.child(SLIDE_ATOM).and_then(|a| a.u16(20)).unwrap_or(7);
    Follows {
        objects: flags & 1 != 0,
        colors: flags & 2 != 0,
        background: flags & 4 != 0,
    }
}

const PLAIN: Colors = [
    [0xff; 3],
    [0; 3],
    [0x80; 3],
    [0; 3],
    [0xbb, 0xe0, 0xe3],
    [0x33, 0x33, 0x99],
    [0, 0x99, 0x99],
    [0x99, 0xcc, 0],
];

impl<'a> Master<'a> {
    pub fn read(book: &Book<'a>, record: Record<'a>, number: usize) -> Self {
        let mut styles = Styles::new(&book.other);
        styles.read(record, true);
        Self {
            record,
            part: format!("ppt/slideMasters/slideMaster{number}.xml"),
            drawing: Drawing::read(record, &|n| book.spend(n)),
            styles,
            colors: colors(record).unwrap_or(PLAIN),
            titles: Vec::new(),
            layouts: RefCell::default(),
        }
    }

    pub fn add_title(&mut self, book: &Book<'a>, record: Record<'a>) -> usize {
        let mut styles = self.styles.clone();
        styles.read(record, false);
        let own = colors(record).filter(|_| !follows(record).colors);
        self.titles.push(TitleMaster {
            drawing: Drawing::read(record, &|n| book.spend(n)),
            record,
            styles,
            colors: own.unwrap_or(self.colors),
        });
        self.titles.len() - 1
    }

    /// The shapes that a slide with this look can follow, nearest first.
    pub fn masters<'m>(&'m self, book: &'m Book<'a>, look: Look) -> Masters<'m, 'a> {
        match look {
            Look::Title(at) => {
                Masters::of(&[&self.titles[at].drawing, &self.drawing], &book.defaults)
            }
            Look::Arrangement(_) => Masters::of(&[&self.drawing], &book.defaults),
        }
    }

    pub fn styles_of(&self, look: Look) -> &Styles {
        match look {
            Look::Title(at) => &self.titles[at].styles,
            Look::Arrangement(_) => &self.styles,
        }
    }

    pub fn colors_of(&self, look: Look) -> &Colors {
        match look {
            Look::Title(at) => &self.titles[at].colors,
            Look::Arrangement(_) => &self.colors,
        }
    }

    /// The shape that shows the date, footer, or number for slides with this look.
    pub fn footer_shape(&self, look: Look, kind: u8) -> Option<&Shape<'a>> {
        let drawing = match look {
            Look::Title(at) => &self.titles[at].drawing,
            Look::Arrangement(_) => &self.drawing,
        };
        find_place(drawing, &[kind])
    }

    fn fonts(&self) -> (Option<u16>, Option<u16>) {
        (
            self.styles.of(TITLE)[0].char.font,
            self.styles.of(BODY)[0].char.font,
        )
    }

    /// The layout for a look, made when the first slide needs it.
    pub fn layout(&self, book: &Book<'a>, look: Look) -> Result<Rc<Layout>, String> {
        let key = match look {
            Look::Arrangement(kind) => arrangement(kind).0,
            Look::Title(at) => 0x1_0000 + at as u32,
        };
        if let Some(layout) = self.layouts.borrow().get(&key) {
            return Ok(layout.clone());
        }
        let number = book.next_layout.get();
        book.next_layout.set(number + 1);
        let part = format!("ppt/slideLayouts/slideLayout{number}.xml");
        let layout = match look {
            Look::Arrangement(kind) => self.plain_layout(book, kind, part)?,
            Look::Title(at) => self.title_layout(book, at, part)?,
        };
        let layout = Rc::new(layout);
        self.layouts.borrow_mut().insert(key, layout.clone());
        Ok(layout)
    }

    fn title_layout(&self, book: &Book<'a>, at: usize, part: String) -> Result<Layout, String> {
        let title = &self.titles[at];
        let masters = Masters::of(&[&title.drawing, &self.drawing], &book.defaults);
        let sheet = Sheet::new(
            book,
            &part,
            Role::Layout,
            &title.drawing,
            masters,
            &title.styles,
            &[],
            &[],
            book.footers.text.clone(),
        );
        let background = if follows(title.record).background {
            String::new()
        } else {
            background(&sheet, &title.drawing)
        };
        let shapes = sheet.tree(&title.drawing.items);
        let mut slots = Vec::new();
        for (kinds, kind, index, usual) in [
            (&[1, 3][..], "ctrTitle", 0, CENTER_TITLE),
            (&[2, 4], "subTitle", 1, CENTER_BODY),
        ] {
            let found = find_place(&title.drawing, kinds);
            if let Some(shape) = found
                && let Some(area) = shape.area()
            {
                let body = shape.text.and_then(own_body);
                let kind_of_text = body.map_or(usual, |b| b.kind);
                let mut levels = title.styles.of(kind_of_text).clone();
                if let Some(ruler) = shape.text.and_then(|t| t.child(RULER)).map(read_ruler) {
                    for (level, own) in levels.iter_mut().zip(&ruler.0) {
                        level.para.apply(own);
                    }
                }
                slots.push(Slot {
                    place: Place::new(kind, index),
                    area,
                    levels,
                });
            }
        }
        let colors = color_override(book, &part, &title.colors, &self.colors)?;
        let timing = timing(&sheet, &title.drawing, title.record);
        let name = if at == 0 {
            "Title Slide".to_owned()
        } else {
            format!("Title Slide {}", at + 1)
        };
        self.add_layout(
            book,
            &part,
            &format!(
                r#"<p:sldLayout {XMLNS} type="title" preserve="1" showMasterSp="0"><p:cSld name="{name}">{background}<p:spTree>{TREE_HEAD}{shapes}</p:spTree></p:cSld>{colors}{timing}</p:sldLayout>"#
            ),
        )?;
        Ok(Layout {
            part,
            slots,
            is_title: true,
        })
    }

    fn plain_layout(&self, book: &Book<'a>, kind: u32, part: String) -> Result<Layout, String> {
        let (kind, name, role) = arrangement(kind);
        let mut slots = Vec::new();
        let mut shapes = String::new();
        for (n, plan) in self.plan(book, kind).into_iter().enumerate() {
            let base = self.styles.of_place(Role::Slide, &plan.place);
            let levels = self.styles.of(plan.text).clone();
            let list = levels_xml(
                &levels,
                Some(base),
                &book.fonts,
                ThemeFont::default(),
                &|number| book.bullet_picture(&part, number),
            );
            let is_title = plan.place.is_title();
            let words = if is_title {
                "Click to edit Master title style"
            } else {
                "Click to edit Master text styles"
            };
            let flow = if plan.place.is_vertical() {
                r#" vert="eaVert""#
            } else {
                ""
            };
            let _ = write!(
                shapes,
                r#"<p:sp><p:nvSpPr><p:cNvPr id="{}" name="{} {}"/><p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr><p:nvPr>{}</p:nvPr></p:nvSpPr><p:spPr>{}</a:xfrm></p:spPr><p:txBody><a:bodyPr{flow}/><a:lstStyle>{list}</a:lstStyle><a:p><a:r><a:rPr/><a:t>{words}</a:t></a:r></a:p></p:txBody></p:sp>"#,
                n + 2,
                if is_title {
                    "Title"
                } else {
                    "Content Placeholder"
                },
                n + 1,
                plan.place.to_xml(),
                plain_frame(plan.area)
            );
            slots.push(Slot {
                place: plan.place,
                area: plan.area,
                levels,
            });
        }
        for (n, (atom, kind)) in FOOTERS.into_iter().enumerate() {
            if find_place(&self.drawing, &[atom]).is_none() {
                continue;
            }
            let text = if kind == "sldNum" {
                field_xml("slidenum", "", "‹#›")
            } else {
                String::new()
            };
            let _ = write!(
                shapes,
                r#"<p:sp><p:nvSpPr><p:cNvPr id="{}" name="Footer Placeholder {}"/><p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr><p:nvPr>{}</p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/><a:p>{text}</a:p></p:txBody></p:sp>"#,
                n + 20,
                n + 19,
                footer_place(kind).to_xml()
            );
        }
        self.add_layout(
            book,
            &part,
            &format!(
                r#"<p:sldLayout {XMLNS} type="{role}" preserve="1"><p:cSld name="{name}"><p:spTree>{TREE_HEAD}{shapes}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>"#
            ),
        )?;
        Ok(Layout {
            part,
            slots,
            is_title: kind == 0,
        })
    }

    fn add_layout(&self, book: &Book<'_>, part: &str, source: &str) -> Result<(), String> {
        let mut parts = book.parts.borrow_mut();
        let kind = format!("{PRESENTATION}.slideLayout+xml");
        parts.add(part, &kind, source.as_bytes().to_vec())?;
        parts.relate(part, "slideMaster", &self.part);
        Ok(())
    }

    /// Where the placeholders of an arrangement go, from the master's title and text.
    fn plan(&self, book: &Book<'_>, kind: u32) -> Vec<Plan> {
        let (w, h) = book.size;
        let share = |v: i32, of: i32| (i64::from(v) * i64::from(of) / 1_000) as i32;
        let area = |l: i32, t: i32, r: i32, b: i32| {
            Area::new(share(w, l), share(h, t), share(w, r), share(h, b))
        };
        let place = |kinds: &[u8], usual: Area| {
            find_place(&self.drawing, kinds)
                .and_then(Shape::area)
                .unwrap_or(usual)
        };
        let title = place(&[1, 3], area(50, 40, 950, 207));
        let body = place(&[2, 4], area(50, 233, 950, 893));
        let is_centered = find_place(&self.drawing, &[4]).is_some();
        let new = |kind: &'static str, index: u32, area: Area, text: u16| Plan {
            place: Place::new(kind, index),
            area,
            text,
        };
        // A part of the text's place, in thousandths.
        let part = |index: u32, l: i32, t: i32, r: i32, b: i32, text: u16| {
            let x = |v: i32| body.left + share(body.width(), v);
            let y = |v: i32| body.top + share(body.height(), v);
            new("", index, Area::new(x(l), y(t), x(r), y(b)), text)
        };
        let heading = || new("title", 0, title, TITLE);
        let half = HALF_BODY;
        let mut out = match kind {
            // Some programs write a master of its own for title slides.
            0 if is_centered => vec![
                new("ctrTitle", 0, title, CENTER_TITLE),
                new("subTitle", 1, body, CENTER_BODY),
            ],
            0 => vec![
                new("ctrTitle", 0, area(75, 311, 925, 525), CENTER_TITLE),
                new("subTitle", 1, area(150, 567, 850, 822), CENTER_BODY),
            ],
            7 => vec![heading()],
            8 => vec![
                heading(),
                part(1, 0, 0, 490, 1_000, half),
                part(2, 510, 0, 1_000, 1_000, half),
            ],
            9 => vec![
                heading(),
                part(1, 0, 0, 1_000, 485, half),
                part(2, 0, 515, 1_000, 1_000, half),
            ],
            0xa => vec![
                heading(),
                part(1, 0, 0, 490, 1_000, half),
                part(2, 510, 0, 1_000, 485, QUARTER_BODY),
                part(3, 510, 515, 1_000, 1_000, QUARTER_BODY),
            ],
            0xb => vec![
                heading(),
                part(1, 0, 0, 490, 485, QUARTER_BODY),
                part(2, 0, 515, 490, 1_000, QUARTER_BODY),
                part(3, 510, 0, 1_000, 1_000, half),
            ],
            0xd => vec![
                heading(),
                part(1, 0, 0, 490, 485, QUARTER_BODY),
                part(2, 510, 0, 1_000, 485, QUARTER_BODY),
                part(3, 0, 515, 1_000, 1_000, half),
            ],
            0xe => vec![
                heading(),
                part(1, 0, 0, 490, 485, QUARTER_BODY),
                part(2, 510, 0, 1_000, 485, QUARTER_BODY),
                part(3, 0, 515, 490, 1_000, QUARTER_BODY),
                part(4, 510, 515, 1_000, 1_000, QUARTER_BODY),
            ],
            0xf => {
                let whole = Area::new(title.left, title.top, body.right, body.bottom);
                vec![new("", 1, whole, BODY)]
            }
            0x10 => Vec::new(),
            0x11 | 0x12 => {
                let (top, bottom) = (title.top, body.bottom);
                let split = body.left + share(body.width(), 760);
                let side = Area::new(split, top, body.right, bottom);
                let main = Area::new(body.left, top, split - share(body.width(), 20), bottom);
                vec![new("title", 0, side, TITLE), new("", 1, main, BODY)]
            }
            _ => vec![heading(), new("", 1, body, BODY)],
        };
        if matches!(kind, 0x11 | 0x12) {
            out.iter_mut().for_each(|p| p.place.make_vertical());
        }
        out
    }

    /// Writes the master and its theme, after every layout that slides need is there.
    pub fn finish(&self, book: &Book<'a>, number: usize) -> Result<(), String> {
        // What people look for when they add a slide.
        let title = if self.titles.is_empty() {
            Look::Arrangement(0)
        } else {
            Look::Title(0)
        };
        for look in [
            title,
            Look::Arrangement(1),
            Look::Arrangement(8),
            Look::Arrangement(7),
            Look::Arrangement(0x10),
        ] {
            self.layout(book, look)?;
        }
        let masters = Masters::of(&[&self.drawing], &book.defaults);
        let sheet = Sheet::new(
            book,
            &self.part,
            Role::Master,
            &self.drawing,
            masters,
            &self.styles,
            &[],
            &[],
            book.footers.text.clone(),
        );
        let background = background(&sheet, &self.drawing);
        let shapes = sheet.tree(&self.drawing.items);
        let timing = timing(&sheet, &self.drawing, self.record);
        let theme = format!("ppt/theme/theme{number}.xml");
        let (major, minor) = self.fonts();
        let style = |tag: &str, kind: u16, index: Option<u16>, role: &'static str| {
            let levels = levels_xml(
                self.styles.of(kind),
                None,
                &book.fonts,
                ThemeFont { index, role },
                &|number| book.bullet_picture(&self.part, number),
            );
            format!("<p:{tag}>{levels}</p:{tag}>")
        };
        let styles = [
            style("titleStyle", TITLE, major, "mj"),
            style("bodyStyle", BODY, minor, "mn"),
            style("otherStyle", OTHER, minor, "mn"),
        ]
        .concat();

        let mut parts = book.parts.borrow_mut();
        let mut list = String::new();
        for layout in self.layouts.borrow().values() {
            let rel = parts.relate(&self.part, "slideLayout", &layout.part);
            let _ = write!(
                list,
                r#"<p:sldLayoutId id="{}" r:id="{rel}"/>"#,
                book.fresh_master_id()
            );
        }
        let source = format!(
            r#"<p:sldMaster {XMLNS} preserve="1"><p:cSld>{background}<p:spTree>{TREE_HEAD}{shapes}</p:spTree></p:cSld><p:clrMap {COLOR_MAP}/><p:sldLayoutIdLst>{list}</p:sldLayoutIdLst>{timing}<p:txStyles>{styles}</p:txStyles></p:sldMaster>"#
        );
        let kind = format!("{PRESENTATION}.slideMaster+xml");
        parts.add(&self.part, &kind, source.into_bytes())?;
        let source = theme_source(book, &self.colors, major, minor);
        parts.add(&theme, THEME_TYPE, source.into_bytes())?;
        parts.relate(&self.part, "theme", &theme);
        Ok(())
    }
}

/// A theme with these colors and fonts.
pub fn theme_source(
    book: &Book<'_>,
    colors: &Colors,
    major: Option<u16>,
    minor: Option<u16>,
) -> String {
    let font = |index: Option<u16>| {
        let name = index.and_then(|i| book.fonts.name(i)).unwrap_or("Arial");
        escape(name)
    };
    let colors = theme_colors(colors);
    theme_xml(
        "Office Theme",
        &std::array::from_fn(|i| colors[i].as_str()),
        &font(major),
        &font(minor),
    )
}

pub fn notes_master_source(shapes: &str, style: &str) -> String {
    format!(
        r#"<p:notesMaster {XMLNS}><p:cSld><p:bg><p:bgPr><a:solidFill><a:schemeClr val="bg1"/></a:solidFill><a:effectLst/></p:bgPr></p:bg><p:spTree>{TREE_HEAD}{shapes}</p:spTree></p:cSld><p:clrMap {COLOR_MAP}/><p:notesStyle>{style}</p:notesStyle></p:notesMaster>"#
    )
}

pub const FOOTERS: [(u8, &str); 3] = [(7, "dt"), (9, "ftr"), (8, "sldNum")];

struct Plan {
    place: Place,
    area: Area,
    text: u16,
}

/// The arrangement that stands for this one, with its name and its type in a .pptx.
fn arrangement(kind: u32) -> (u32, &'static str, &'static str) {
    match kind {
        0 | 2 => (0, "Title Slide", "title"),
        7 => (7, "Title Only", "titleOnly"),
        8 => (8, "Two Content", "twoObj"),
        9 => (9, "Two Rows", "objOverTx"),
        0xa => (0xa, "Content and Two Contents", "objAndTwoObj"),
        0xb => (0xb, "Two Contents and Content", "twoObjAndObj"),
        0xd => (0xd, "Two Contents over Content", "twoObjOverTx"),
        0xe => (0xe, "Four Contents", "fourObj"),
        0xf => (0xf, "Content", "objOnly"),
        0x10 => (0x10, "Blank", "blank"),
        0x11 | 0x12 => (0x11, "Vertical Title and Text", "vertTitleAndTx"),
        _ => (1, "Title and Content", "obj"),
    }
}

pub fn find_place<'d, 'a>(drawing: &'d Drawing<'a>, kinds: &[u8]) -> Option<&'d Shape<'a>> {
    let mut found = None;
    drawing.each(&mut |shape| {
        let kind = shape.client_child(3011).and_then(|a| a.u8(4));
        if found.is_none() && kind.is_some_and(|k| kinds.contains(&k)) {
            found = Some(shape);
        }
    });
    found
}

/// The `p:bg` element for a drawing's background.
pub fn background<'a>(sheet: &Sheet<'_, 'a>, drawing: &Drawing<'a>) -> String {
    let Some(shape) = &drawing.background else {
        return String::new();
    };
    let look = sheet.masters.look(shape);
    let xml = match fill(sheet.book, sheet.part, &look, 1) {
        Fill::Xml(xml) if xml != "<a:noFill/>" => xml,
        _ => format!("<a:solidFill>{}</a:solidFill>", Color::Scheme(0).to_xml()),
    };
    format!("<p:bg><p:bgPr>{xml}<a:effectLst/></p:bgPr></p:bg>")
}

/// The color part of a slide: nothing special, or colors of its own.
pub fn color_override(
    book: &Book<'_>,
    part: &str,
    own: &Colors,
    master: &Colors,
) -> Result<String, String> {
    if own == master {
        return Ok("<p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr>".into());
    }
    let number = book.next_override.get();
    book.next_override.set(number + 1);
    let name = format!("ppt/theme/themeOverride{number}.xml");
    let source = format!(
        r#"<a:themeOverride xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">{}</a:themeOverride>"#,
        scheme_xml(own)
    );
    let mut parts = book.parts.borrow_mut();
    parts.add(
        &name,
        "application/vnd.openxmlformats-officedocument.themeOverride+xml",
        source.into_bytes(),
    )?;
    parts.relate(part, "themeOverride", &name);
    Ok(format!(
        "<p:clrMapOvr><a:overrideClrMapping {COLOR_MAP}/></p:clrMapOvr>"
    ))
}

/// The dates, footers, and numbers that slides show.
#[derive(Debug, Clone, Default)]
pub struct Footers {
    pub text: FieldText,
    pub date: bool,
    pub number: bool,
    pub footer: bool,
}

pub fn footers(record: Record<'_>) -> Footers {
    let atom = record.child(4058);
    let flags = atom.and_then(|a| a.u16(2)).unwrap_or(0);
    let has = |bit: u16| flags & bit != 0;
    let format = atom.and_then(|a| a.u16(0)).unwrap_or(0).min(12) as u8;
    Footers {
        text: FieldText {
            date: record.string(0).unwrap_or_default(),
            today: has(2).then_some(format),
            header: record.string(1).unwrap_or_default(),
            footer: record.string(2).unwrap_or_default(),
            number: None,
        },
        date: has(1),
        number: has(8),
        footer: has(32),
    }
}

/// The dates, footers, and numbers of a slide, which the master only has places for.
pub fn footer_shapes<'a>(
    sheet: &Sheet<'_, 'a>,
    master: &Master<'a>,
    look: Look,
    on: &Footers,
) -> String {
    let mut out = String::new();
    for (atom, kind) in FOOTERS {
        let is_on = match kind {
            "dt" => on.date,
            "ftr" => on.footer && !on.text.footer.is_empty(),
            _ => on.number,
        };
        if !is_on || sheet.has_place(kind) {
            continue;
        }
        let Some(shape) = master.footer_shape(look, atom) else {
            continue;
        };
        let body: Option<Body<'_>> = shape.text.and_then(own_body);
        let Some(body) = body else { continue };
        let number = sheet.fresh_id();
        let _ = write!(
            out,
            r#"<p:sp><p:nvSpPr><p:cNvPr id="{number}" name="{} {}"/><p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr><p:nvPr>{}</p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/>{}</p:txBody></p:sp>"#,
            match kind {
                "dt" => "Date Placeholder",
                "ftr" => "Footer Placeholder",
                _ => "Slide Number Placeholder",
            },
            number - 1,
            footer_place(kind).to_xml(),
            sheet.paragraphs(&body, &sheet.levels(&body, true))
        );
    }
    out
}

/// What text looks like outside of placeholders, as the file's environment says.
pub fn other_levels(environment: Option<Record<'_>>) -> Levels {
    let mut levels = super::style::standard_levels();
    let Some(environment) = environment else {
        return levels;
    };
    let mut all = Level::default();
    let reader = |kind: u16| {
        environment
            .child(kind)
            .map(|r| super::style::Reader::new(r.data))
    };
    if let Some(char) = reader(4004).and_then(|mut r| r.char()) {
        all.char = char.0;
    }
    if let Some(para) = reader(4005).and_then(|mut r| r.para()) {
        all.para = para;
    }
    levels.iter_mut().for_each(|l| l.apply(&all));
    if let Some(atom) = environment.child_of(TEXT_STYLE, OTHER) {
        read_master_style(atom, &mut levels, false);
    }
    levels
}
