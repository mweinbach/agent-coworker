//! Turns the drawing of one slide, layout, master, or notes page into shapes of a .pptx.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use super::Book;
use super::links::Click;
use super::look::{line, surface};
use super::masters::{Slot, Styles};
use super::props::{Color, Look, Tone, id};
use super::shape::{Area, Drawing, Ends, Item, Masters, Shape};
use super::style::{Levels, ThemeFont, levels_xml};
use super::text::{Body, Context, FieldText, INTERACTION, NEWER_STYLE, OTHER};
use super::{emu, geometry, objects, table};
use crate::slides::xml::escape;

const PLACEHOLDER: u16 = 3011;
/// Marks dates, footers, and numbers that later versions put on the slide itself.
const FOOTER_PLACEHOLDER: u16 = 0x420;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Master,
    Layout,
    Slide,
    Notes,
    NotesMaster,
}

/// What a placeholder is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub kind: &'static str,
    pub index: u32,
    is_vertical: bool,
}

impl Place {
    pub fn new(kind: &'static str, index: u32) -> Self {
        Self {
            kind,
            index,
            is_vertical: false,
        }
    }

    pub fn is_vertical(&self) -> bool {
        self.is_vertical
    }

    pub fn make_vertical(&mut self) {
        self.is_vertical = true;
    }

    pub fn is_title(&self) -> bool {
        matches!(self.kind, "title" | "ctrTitle")
    }

    pub fn is_footer(&self) -> bool {
        matches!(self.kind, "dt" | "ftr" | "sldNum" | "hdr")
    }

    pub fn to_xml(&self) -> String {
        let mut out = String::from("<p:ph");
        if !self.kind.is_empty() {
            let _ = write!(out, r#" type="{}""#, self.kind);
        }
        if self.is_vertical {
            out.push_str(r#" orient="vert""#);
        }
        if self.is_footer() {
            let size = if self.kind == "dt" { "half" } else { "quarter" };
            let _ = write!(out, r#" sz="{size}""#);
        }
        if self.index != 0 {
            let _ = write!(out, r#" idx="{}""#, self.index);
        }
        out.push_str("/>");
        out
    }
}

/// The numbers that dates, footers, and slide numbers have in every layout.
pub fn footer_place(kind: &'static str) -> Place {
    let index = match kind {
        "dt" => 10,
        "ftr" => 11,
        _ => 12,
    };
    Place::new(kind, index)
}

pub(super) fn kind_of_place(shape: &Shape<'_>) -> Option<u8> {
    shape
        .client_child(PLACEHOLDER)
        .and_then(|a| a.u8(4))
        .filter(|k| *k != 0)
        .or_else(|| shape.client_child(FOOTER_PLACEHOLDER)?.u8(0))
}

pub struct Sheet<'s, 'a> {
    pub book: &'s Book<'a>,
    pub part: &'s str,
    pub role: Role,
    pub masters: Masters<'s, 'a>,
    pub styles: &'s Styles,
    /// The placeholders of the layout that a slide uses.
    pub slots: &'s [Slot],
    /// Text that the file keeps outside of the drawing.
    pub outline: &'s [Body<'a>],
    pub fields: FieldText,
    pub ends: &'s HashMap<u32, Ends>,
    ids: RefCell<HashMap<u32, u32>>,
    written: RefCell<HashSet<u32>>,
    next_id: Cell<u32>,
    places: RefCell<Vec<Place>>,
    shown: RefCell<HashSet<usize>>,
}

impl<'s, 'a> Sheet<'s, 'a> {
    #[allow(
        clippy::too_many_arguments,
        reason = "each field is named where it is used"
    )]
    pub fn new(
        book: &'s Book<'a>,
        part: &'s str,
        role: Role,
        drawing: &'s Drawing<'a>,
        masters: Masters<'s, 'a>,
        styles: &'s Styles,
        slots: &'s [Slot],
        outline: &'s [Body<'a>],
        fields: FieldText,
    ) -> Self {
        let mut ids = HashMap::new();
        // Number 1 is the list of shapes itself.
        let mut next = 2;
        drawing.each(&mut |shape| {
            ids.entry(shape.id).or_insert_with(|| {
                next += 1;
                next - 1
            });
        });
        Self {
            book,
            part,
            role,
            masters,
            styles,
            slots,
            outline,
            fields,
            ends: &drawing.ends,
            ids: RefCell::new(ids),
            written: RefCell::default(),
            next_id: Cell::new(next),
            places: RefCell::default(),
            shown: RefCell::default(),
        }
    }

    pub fn fresh_id(&self) -> u32 {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        id
    }

    /// The new number of a shape. A second shape with the same old number gets one of its own.
    pub fn id(&self, shape: &Shape<'_>) -> u32 {
        let known = self.ids.borrow().get(&shape.id).copied();
        match known {
            Some(id) if self.written.borrow_mut().insert(shape.id) => id,
            _ => self.fresh_id(),
        }
    }

    /// The new number of a shape that something else on the slide refers to.
    pub fn id_of(&self, old: u32) -> Option<u32> {
        self.ids.borrow().get(&old).copied()
    }

    /// The new number of a shape that is written already.
    pub fn shown_id(&self, old: u32) -> Option<u32> {
        let is_written = self.written.borrow().contains(&old);
        self.id_of(old).filter(|_| is_written)
    }

    pub fn has_place(&self, kind: &str) -> bool {
        self.places.borrow().iter().any(|p| p.kind == kind)
    }

    pub fn tree(&self, items: &[Item<'a>]) -> String {
        let mut out = String::new();
        for item in items {
            self.item(item, &mut out);
        }
        out
    }

    fn item(&self, item: &Item<'a>, out: &mut String) {
        let (shape, members) = match item {
            Item::Shape(shape) => return self.shape(shape, out),
            Item::Group(shape, members) => (shape, members),
        };
        if shape.is_deleted() {
            return;
        }
        if shape.props.get(id::TABLE_FLAGS).is_some_and(|f| f & 1 != 0)
            && let Some(xml) = table::to_xml(self, shape, members)
        {
            out.push_str(&xml);
            return;
        }
        let (Some(area), Some(space)) = (shape.area(), shape.space) else {
            members.iter().for_each(|m| self.item(m, out));
            return;
        };
        let place = format!(
            "{}{}",
            frame(shape, area),
            format_args!(
                r#"<a:chOff x="{}" y="{}"/><a:chExt cx="{}" cy="{}"/></a:xfrm>"#,
                emu(space.left),
                emu(space.top),
                emu(space.width()),
                emu(space.height())
            )
        );
        let _ = write!(
            out,
            "<p:grpSp><p:nvGrpSpPr>{}<p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr>{place}</p:grpSpPr>",
            self.name(shape, "Group")
        );
        members.iter().for_each(|m| self.item(m, out));
        out.push_str("</p:grpSp>");
    }

    /// The `p:cNvPr` element with the shape's number, name, description, and link.
    pub fn name(&self, shape: &Shape<'a>, kind: &str) -> String {
        let number = self.id(shape);
        let name = shape
            .props
            .text(id::NAME)
            .unwrap_or_else(|| format!("{kind} {}", number - 1));
        let mut attrs = String::new();
        if let Some(words) = shape.props.text(id::DESCRIPTION) {
            let _ = write!(attrs, r#" descr="{}""#, escape(&words));
        }
        let look = self.masters.look(shape);
        if look.flag(id::SHAPE_FLAGS, 1) == Some(true) {
            attrs.push_str(r#" hidden="1""#);
        }
        let click = shape
            .client
            .and_then(|c| c.child_of(INTERACTION, 0))
            .and_then(Click::read)
            .and_then(|click| self.link(&click))
            .unwrap_or_default();
        format!(
            r#"<p:cNvPr id="{number}" name="{}"{attrs}>{click}</p:cNvPr>"#,
            escape(&name)
        )
    }

    fn link(&self, click: &Click) -> Option<String> {
        let sound = self.book.sound(self.part, click.sound);
        let mut parts = self.book.parts.borrow_mut();
        self.book
            .links
            .to_xml(click, self.part, &mut parts, sound, &self.book.remarks)
    }

    /// Whether a shape only shows people where to type, which is not part of any slide.
    fn is_prompt(&self, shape: &Shape<'a>) -> bool {
        matches!(self.role, Role::Master | Role::Layout | Role::NotesMaster)
            && kind_of_place(shape).is_some()
    }

    /// The role of a shape that fills a place of the layout.
    pub fn place(&self, shape: &Shape<'a>) -> Option<Place> {
        let kind = kind_of_place(shape)?;
        let atom = shape.client_child(PLACEHOLDER);
        let at = atom.and_then(|a| a.i32(0)).unwrap_or(-1);
        let position = u32::try_from(at).ok().filter(|p| *p < 1_000);
        let new = Place::new;
        let place = match (self.role, kind) {
            (Role::Master, 1 | 3) => new("title", 0),
            (Role::Master, 2 | 4) => new("body", 1),
            (Role::Master, 7) => new("dt", 2),
            (Role::Master, 9) => new("ftr", 3),
            (Role::Master, 8) => new("sldNum", 4),
            (Role::Layout, 1 | 3) => new("ctrTitle", 0),
            (Role::Layout, 2 | 4) => new("subTitle", 1),
            (Role::NotesMaster, 10) => new("hdr", 0),
            (Role::NotesMaster, 7) => new("dt", 1),
            (Role::NotesMaster, 5) => new("sldImg", 2),
            (Role::NotesMaster, 6) => new("body", 3),
            (Role::NotesMaster, 9) => new("ftr", 4),
            (Role::NotesMaster, 8) => new("sldNum", 5),
            (Role::Notes, 11) => new("sldImg", 0),
            (Role::Notes, 12) => new("body", 1),
            (Role::Notes, 10) => new("hdr", 9),
            (Role::Layout | Role::Slide | Role::Notes, 7) => footer_place("dt"),
            (Role::Layout | Role::Slide | Role::Notes, 9) => footer_place("ftr"),
            (Role::Layout | Role::Slide | Role::Notes, 8) => footer_place("sldNum"),
            (Role::Slide, 13 | 15 | 17) => {
                let is_centered = self.slots.iter().any(|s| s.place.kind == "ctrTitle");
                Place {
                    kind: if is_centered { "ctrTitle" } else { "title" },
                    index: 0,
                    is_vertical: kind == 17,
                }
            }
            (Role::Slide, 14 | 16 | 18..=26) => {
                let index = position.unwrap_or(1).max(1);
                let is_subtitle = self
                    .slots
                    .iter()
                    .any(|s| s.place.kind == "subTitle" && s.place.index == index);
                Place {
                    kind: if is_subtitle { "subTitle" } else { "" },
                    index,
                    is_vertical: matches!(kind, 18 | 25),
                }
            }
            _ => return None,
        };
        // A second shape for the same place is a shape of its own.
        let mut places = self.places.borrow_mut();
        let is_taken = places
            .iter()
            .any(|p| p.index == place.index && p.is_title() == place.is_title());
        if is_taken {
            return None;
        }
        places.push(place.clone());
        Some(place)
    }

    pub fn slot(&self, place: &Place) -> Option<&'s Slot> {
        self.slots.iter().find(|s| {
            s.place.index == place.index && (s.place.kind == place.kind || place.index != 0)
        })
    }

    /// The text settings a shape has before its own list style.
    fn base(&self, place: Option<&Place>) -> &'s Levels {
        match place {
            Some(place) => match self.slot(place) {
                Some(slot) => &slot.levels,
                None => self.styles.of_place(self.role, place),
            },
            None => self.styles.of(OTHER),
        }
    }

    /// The text of a shape, from the slide or from the outline.
    pub fn body(&self, shape: &Shape<'a>) -> Option<Body<'a>> {
        let text_box = shape.text?;
        let mut body = match super::text::outline_index(text_box) {
            Some(index) => {
                self.shown.borrow_mut().insert(index);
                self.outline.get(index).cloned()
            }
            None => super::text::own_body(text_box),
        }?;
        let newer = shape
            .client
            .and_then(|c| super::extension(c, "___PPT9"))
            .and_then(|tag| tag.child(NEWER_STYLE));
        body.newer = newer.or(body.newer);
        Some(body)
    }

    /// Text that no shape on the slide shows. It still belongs to the slide.
    pub fn loose_text(&self, size: Area) -> String {
        let mut out = String::new();
        for (index, body) in self.outline.iter().enumerate() {
            if self.shown.borrow().contains(&index) || body.is_blank() {
                continue;
            }
            let place = if matches!(body.kind, 0 | 6) {
                Place::new("title", 0)
            } else {
                Place::new("", index.max(1) as u32)
            };
            let slot = self.slot(&place);
            let is_free = !self
                .places
                .borrow()
                .iter()
                .any(|p| p.index == place.index && p.is_title() == place.is_title());
            let number = self.fresh_id();
            let (role, position) = if slot.is_some() && is_free {
                self.places.borrow_mut().push(place.clone());
                (place.to_xml(), String::new())
            } else {
                // Without a place in the layout, texts go below each other.
                let row = size.height() / 6;
                let top = (index.min(4) as i32 + 1) * row;
                let area = Area::new(size.width() / 12, top, size.width() * 11 / 12, top + row);
                (
                    String::new(),
                    format!("{}</a:xfrm>{}", plain_frame(area), RECTANGLE),
                )
            };
            let base = self.base((!role.is_empty()).then_some(&place));
            let _ = write!(
                out,
                r#"<p:sp><p:nvSpPr><p:cNvPr id="{number}" name="Text {}"/><p:cNvSpPr/><p:nvPr>{role}</p:nvPr></p:nvSpPr><p:spPr>{position}</p:spPr><p:txBody><a:bodyPr/>{}</p:txBody></p:sp>"#,
                number - 1,
                self.text(body, base, false)
            );
        }
        out
    }

    /// The settings a text starts from. A footer takes its look from the master's own text.
    pub fn levels(&self, body: &Body<'a>, is_footer: bool) -> Levels {
        let mut levels = self.styles.of(body.kind).clone();
        if let Some(ruler) = body.ruler() {
            for (level, own) in levels.iter_mut().zip(&ruler.0) {
                level.para.apply(own);
            }
        }
        if is_footer {
            levels[0].apply(&body.first_look());
        }
        levels
    }

    pub fn paragraphs(&self, body: &Body<'a>, levels: &Levels) -> String {
        let book = self.book;
        let pictures = |number: u16| book.bullet_picture(self.part, number);
        let link = |click: &Click| self.link(click);
        let context = Context {
            levels,
            fonts: &book.fonts,
            fields: &self.fields,
            pictures: &pictures,
            link: &link,
        };
        body.to_xml(&context, &|n| book.spend(n))
    }

    /// The list style and paragraphs of a text.
    pub fn text(&self, body: &Body<'a>, base: &Levels, is_footer: bool) -> String {
        let levels = self.levels(body, is_footer);
        let list = levels_xml(
            &levels,
            Some(base),
            &self.book.fonts,
            ThemeFont::default(),
            &|number| self.book.bullet_picture(self.part, number),
        );
        let paragraphs = self.paragraphs(body, &levels);
        format!("<a:lstStyle>{list}</a:lstStyle>{paragraphs}")
    }

    fn shape(&self, shape: &Shape<'a>, out: &mut String) {
        if shape.is_deleted() || shape.is_background() {
            return;
        }
        if let Some(xml) = objects::to_xml(self, shape) {
            out.push_str(&xml);
            return;
        }
        let look = self.masters.look(shape);
        let is_text_art = matches!(shape.kind, 24..=31 | 136..=175);
        if is_text_art && let Some(text) = look.own().text(id::ART_TEXT) {
            let _ = write!(out, "{}", self.text_art(shape, &look, &text));
            return;
        }
        if let Some(xml) = self.picture(shape, &look) {
            out.push_str(&xml);
            return;
        }
        let place = self.place(shape);
        if place.is_none() && self.is_prompt(shape) {
            return;
        }
        let slot = place.as_ref().and_then(|p| self.slot(p));
        let Some(area) = shape.area().or_else(|| slot.map(|s| s.area)) else {
            return;
        };
        let body = self.body(shape);
        if is_line(shape.kind) && place.is_none() && body.as_ref().is_none_or(Body::is_blank) {
            out.push_str(&self.connector(shape, &look, area));
            return;
        }

        // A placeholder that follows the master's only says what is different.
        let inherits = slot.is_some() && self.masters.of_shape(shape).is_some();
        let is_turned = shape.rotation() != 0.0 || shape.flips() != (false, false);
        let mut properties = String::new();
        if !(slot.is_some_and(|s| s.area.is_near(&area)) && !is_turned) {
            let _ = write!(properties, "{}</a:xfrm>", frame(shape, area));
        }
        if !inherits || shape.kind != 1 {
            properties.push_str(&geometry::to_xml(
                shape.kind,
                &look,
                f64::from(area.width()),
                f64::from(area.height()),
            ));
        }
        let surface = surface(self.book, self.part, &look, shape.kind, inherits);
        properties.push_str(&surface.xml);

        let label = match &place {
            Some(place) if place.is_title() => "Title",
            Some(place) => match place.kind {
                "subTitle" => "Subtitle",
                "dt" => "Date Placeholder",
                "ftr" => "Footer Placeholder",
                "sldNum" => "Slide Number Placeholder",
                "hdr" => "Header Placeholder",
                "sldImg" => "Slide Image Placeholder",
                _ => "Content Placeholder",
            },
            None => label(shape.kind),
        };
        let text_box = if shape.kind == 202 && place.is_none() {
            r#" txBox="1""#
        } else {
            ""
        };
        let locks = if place.is_some() {
            r#"<a:spLocks noGrp="1"/>"#
        } else {
            ""
        };
        let background = if surface.shows_background {
            r#" useBgFill="1""#
        } else {
            ""
        };
        let _ = write!(
            out,
            r#"<p:sp{background}><p:nvSpPr>{}<p:cNvSpPr{text_box}>{locks}</p:cNvSpPr><p:nvPr>{}</p:nvPr></p:nvSpPr><p:spPr>{properties}</p:spPr>"#,
            self.name(shape, label),
            place.as_ref().map(Place::to_xml).unwrap_or_default()
        );
        let base = self.base(place.as_ref());
        let is_picture = place.as_ref().is_some_and(|p| p.kind == "sldImg");
        match body {
            Some(body) => {
                let is_footer =
                    matches!(self.role, Role::Master | Role::Layout | Role::NotesMaster)
                        && place.as_ref().is_some_and(Place::is_footer);
                let _ = write!(
                    out,
                    "<p:txBody>{}{}</p:txBody>",
                    body_properties(&look, inherits, place.is_some()),
                    self.text(&body, base, is_footer)
                );
            }
            None if place.is_some() && !is_picture => {
                let _ = write!(
                    out,
                    "<p:txBody>{}<a:lstStyle/><a:p/></p:txBody>",
                    body_properties(&look, inherits, true)
                );
            }
            None => {}
        }
        out.push_str("</p:sp>");
    }

    fn connector(&self, shape: &Shape<'a>, look: &Look<'_, 'a>, area: Area) -> String {
        let mut held = String::new();
        if let Some(ends) = self.ends.get(&shape.id) {
            for (name, end) in ["stCxn", "endCxn"].iter().zip(ends) {
                if let Some((other, site)) = end
                    && let Some(other) = self.id_of(*other)
                {
                    let _ = write!(held, r#"<a:{name} id="{other}" idx="{site}"/>"#);
                }
            }
        }
        format!(
            "<p:cxnSp><p:nvCxnSpPr>{}<p:cNvCxnSpPr>{held}</p:cNvCxnSpPr><p:nvPr/></p:nvCxnSpPr><p:spPr>{}</a:xfrm>{}{}{}</p:spPr></p:cxnSp>",
            self.name(shape, label(shape.kind)),
            frame(shape, area),
            geometry::to_xml(
                shape.kind,
                look,
                f64::from(area.width()),
                f64::from(area.height())
            ),
            line(look, shape.kind),
            super::look::shadow(look).unwrap_or_default()
        )
    }

    fn picture(&self, shape: &Shape<'a>, look: &Look<'_, 'a>) -> Option<String> {
        if shape.kind != 75 {
            return None;
        }
        self.picture_with(shape, look, "")
    }

    /// A picture element. `media` goes into its last properties, for sounds and movies.
    pub fn picture_with(
        &self,
        shape: &Shape<'a>,
        look: &Look<'_, 'a>,
        media: &str,
    ) -> Option<String> {
        let area = shape.area()?;
        let picture = self.picture_fill(look)?;
        let surface = surface(self.book, self.part, look, shape.kind, false);
        Some(format!(
            r#"<p:pic><p:nvPicPr>{}<p:cNvPicPr><a:picLocks noChangeAspect="1"/></p:cNvPicPr><p:nvPr>{media}</p:nvPr></p:nvPicPr>{picture}<p:spPr>{}</a:xfrm>{}{}</p:spPr></p:pic>"#,
            self.name(shape, "Picture"),
            frame(shape, area),
            RECTANGLE,
            surface.xml
        ))
    }

    /// The `p:blipFill` of a shape that shows a picture.
    pub fn picture_fill(&self, look: &Look<'_, 'a>) -> Option<String> {
        let rel = self.book.picture(self.part, look.get(id::PICTURE)?)?;
        let mut effects = String::new();
        if look.get(id::CLEAR_COLOR).is_some() {
            let color = Tone::read(look, id::CLEAR_COLOR, Color::Rgb([0xff; 3]));
            let _ = write!(
                effects,
                "<a:clrChange><a:clrFrom>{}</a:clrFrom><a:clrTo>{}</a:clrTo></a:clrChange>",
                color.to_xml(None),
                color.to_xml(Some(0))
            );
        }
        if look.flag(id::PICTURE_FLAGS, 1) == Some(true) {
            effects.push_str(r#"<a:biLevel thresh="50000"/>"#);
        }
        if look.flag(id::PICTURE_FLAGS, 2) == Some(true) {
            effects.push_str("<a:grayscl/>");
        }
        let brightness = f64::from(look.int(id::BRIGHTNESS).unwrap_or(0)) / 32_768.0;
        let gain = look
            .get(id::CONTRAST)
            .map_or(1.0, |c| f64::from(c) / 65_536.0);
        let contrast = if gain <= 1.0 {
            gain - 1.0
        } else {
            1.0 - 1.0 / gain
        };
        if brightness != 0.0 || contrast != 0.0 {
            let share = |v: f64| (v.clamp(-1.0, 1.0) * 100_000.0).round() as i64;
            let _ = write!(
                effects,
                r#"<a:lum bright="{}" contrast="{}"/>"#,
                share(brightness),
                share(contrast)
            );
        }
        let edge = |id: u16| {
            let share = look.get(id).map_or(0.0, super::props::fixed);
            (share.clamp(-10.0, 10.0) * 100_000.0).round() as i64
        };
        let mut edges = [id::CROP_LEFT, id::CROP_TOP, id::CROP_RIGHT, id::CROP_BOTTOM].map(edge);
        // Cutting off everything is a mistake of the program that wrote the file.
        if edges[0] + edges[2] >= 100_000 || edges[1] + edges[3] >= 100_000 {
            edges = [0; 4];
        }
        let [left, top, right, bottom] = edges;
        Some(format!(
            r#"<p:blipFill><a:blip r:embed="{rel}">{effects}</a:blip><a:srcRect l="{left}" t="{top}" r="{right}" b="{bottom}"/><a:stretch><a:fillRect/></a:stretch></p:blipFill>"#
        ))
    }

    /// WordArt as text that keeps its bend.
    fn text_art(&self, shape: &Shape<'a>, look: &Look<'_, 'a>, text: &str) -> String {
        let Some(area) = shape.area() else {
            return String::new();
        };
        if !matches!(shape.kind, 24 | 136) {
            self.book.remarks.add(super::remarks::Remark::WordArt);
        }
        let lines: Vec<&str> = text.split(['\r', '\n', '\u{b}']).collect();
        // The letters fill the shape, whatever size the file mentions.
        let longest = lines.iter().map(|l| l.chars().count()).max().unwrap_or(1);
        let height = f64::from(area.height()) / 8.0 / 1.2 / lines.len() as f64;
        let width = f64::from(area.width()) / 8.0 / 0.55 / longest.max(1) as f64;
        let size = height.min(width).clamp(4.0, 400.0).round();
        let flag = |bit: u32| u8::from(look.flag(id::ART_FLAGS, bit) == Some(true));
        let font = look
            .own()
            .text(id::ART_FONT)
            .map(|name| format!(r#"<a:latin typeface="{}"/>"#, escape(&name)))
            .unwrap_or_default();
        let surface = surface(self.book, self.part, look, shape.kind, false);
        // Lines come before fills inside letters.
        let (outline, rest) = match surface.xml.find("<a:ln") {
            Some(at) => {
                let end = surface.xml[at..]
                    .find("</a:ln>")
                    .map_or(surface.xml.len(), |e| at + e + "</a:ln>".len());
                (
                    surface.xml[at..end].to_owned(),
                    format!("{}{}", &surface.xml[..at], &surface.xml[end..]),
                )
            }
            None => (String::new(), surface.xml),
        };
        let align = match look.get(id::ART_ALIGN).unwrap_or(1) {
            2 => "l",
            3 => "r",
            _ => "ctr",
        };
        let paragraphs: String = lines
            .iter()
            .map(|text| {
                format!(
                    r#"<a:p><a:pPr algn="{align}"/><a:r><a:rPr sz="{:.0}" b="{}" i="{}">{outline}{rest}{font}</a:rPr><a:t>{}</a:t></a:r></a:p>"#,
                    size * 100.0,
                    flag(5),
                    flag(4),
                    escape(text)
                )
            })
            .collect();
        format!(
            r#"<p:sp><p:nvSpPr>{}<p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr>{}</a:xfrm>{RECTANGLE}<a:noFill/></p:spPr><p:txBody><a:bodyPr wrap="none" lIns="0" tIns="0" rIns="0" bIns="0" anchor="ctr" fromWordArt="1"><a:prstTxWarp prst="{}"><a:avLst/></a:prstTxWarp></a:bodyPr><a:lstStyle/>{paragraphs}</p:txBody></p:sp>"#,
            self.name(shape, "WordArt"),
            frame(shape, area),
            text_warp(shape.kind)
        )
    }
}

pub const RECTANGLE: &str = r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom>"#;

fn is_line(kind: u16) -> bool {
    matches!(kind, 20 | 32..=40)
}

fn label(kind: u16) -> &'static str {
    match kind {
        20 => "Line",
        32..=40 => "Connector",
        202 => "Text Box",
        1 => "Rectangle",
        3 => "Oval",
        0 => "Freeform",
        75 => "Picture",
        _ => "Shape",
    }
}

fn text_warp(kind: u16) -> &'static str {
    const NAMES: [&str; 40] = [
        "textPlain",
        "textStop",
        "textTriangle",
        "textTriangleInverted",
        "textChevron",
        "textChevronInverted",
        "textRingInside",
        "textRingOutside",
        "textArchUp",
        "textArchDown",
        "textCircle",
        "textButton",
        "textArchUpPour",
        "textArchDownPour",
        "textCirclePour",
        "textButtonPour",
        "textCurveUp",
        "textCurveDown",
        "textCascadeUp",
        "textCascadeDown",
        "textWave1",
        "textWave2",
        "textDoubleWave1",
        "textWave4",
        "textInflate",
        "textDeflate",
        "textInflateBottom",
        "textDeflateBottom",
        "textInflateTop",
        "textDeflateTop",
        "textDeflateInflate",
        "textDeflateInflateDeflate",
        "textFadeRight",
        "textFadeLeft",
        "textFadeUp",
        "textFadeDown",
        "textSlantUp",
        "textSlantDown",
        "textCanUp",
        "textCanDown",
    ];
    usize::from(kind)
        .checked_sub(136)
        .and_then(|i| NAMES.get(i))
        .unwrap_or(&NAMES[0])
}

/// The start of an `a:xfrm`, up to where a group adds its own space.
pub fn frame(shape: &Shape<'_>, area: Area) -> String {
    let mut attrs = String::new();
    let turn = (shape.rotation() * 60_000.0).round() as i64 % 21_600_000;
    if turn != 0 {
        let _ = write!(attrs, r#" rot="{turn}""#);
    }
    let (across, down) = shape.flips();
    if across {
        attrs.push_str(r#" flipH="1""#);
    }
    if down {
        attrs.push_str(r#" flipV="1""#);
    }
    format!("<a:xfrm{attrs}>{}", &plain_frame(area)["<a:xfrm>".len()..])
}

pub fn plain_frame(area: Area) -> String {
    format!(
        r#"<a:xfrm><a:off x="{}" y="{}"/><a:ext cx="{}" cy="{}"/>"#,
        emu(area.left),
        emu(area.top),
        emu(area.width()),
        emu(area.height())
    )
}

/// How text sits in its shape. Text boxes only say what is not usual, unless something above
/// them could say otherwise.
pub fn body_properties(look: &Look<'_, '_>, inherits: bool, is_placeholder: bool) -> String {
    let own = look.own();
    let wanted = |id: u16| !inherits || own.get(id).is_some();
    let mut out = String::from("<a:bodyPr");
    let flow = look.get(id::TEXT_FLOW).unwrap_or(0);
    let turns = look.get(id::FONT_ROTATION).unwrap_or(0);
    if wanted(id::TEXT_FLOW) {
        let name = match (flow, turns) {
            (1 | 5, _) => "eaVert",
            (2, _) | (0 | 4, 3) => "vert270",
            (3, _) | (0 | 4, 1) => "vert",
            _ if is_placeholder => "horz",
            _ => "",
        };
        if turns == 2 {
            out.push_str(r#" rot="10800000""#);
        }
        if !name.is_empty() {
            let _ = write!(out, r#" vert="{name}""#);
        }
    }
    if wanted(id::WRAP) {
        let name = if look.get(id::WRAP) == Some(2) {
            "none"
        } else {
            "square"
        };
        let _ = write!(out, r#" wrap="{name}""#);
    }
    for (name, id, default) in [
        ("lIns", id::TEXT_LEFT, 91_440),
        ("tIns", id::TEXT_TOP, 45_720),
        ("rIns", id::TEXT_RIGHT, 91_440),
        ("bIns", id::TEXT_BOTTOM, 45_720),
    ] {
        if wanted(id) {
            let value = look.int(id).unwrap_or(default).clamp(-9_144_000, 9_144_000);
            if is_placeholder || value != default {
                let _ = write!(out, r#" {name}="{value}""#);
            }
        }
    }
    if wanted(id::ANCHOR) {
        let anchor = look.get(id::ANCHOR).unwrap_or(0);
        let name = match anchor {
            1 | 4 => "ctr",
            2 | 5 | 7 | 9 => "b",
            _ => "t",
        };
        let _ = write!(out, r#" anchor="{name}""#);
        if matches!(anchor, 3..=5 | 8 | 9) {
            out.push_str(r#" anchorCtr="1""#);
        }
    }
    if look.flag(id::TEXT_FLAGS, 1) == Some(true) && !is_placeholder {
        out.push_str("><a:spAutoFit/></a:bodyPr>");
    } else {
        out.push_str("/>");
    }
    out
}
