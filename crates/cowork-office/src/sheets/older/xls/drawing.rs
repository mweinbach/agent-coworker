//! Shapes, pictures, charts, and notes that lie over the cells of an .xls.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write as _;

use super::chart;
use super::globals::Globals;
use super::grid::{Corner, Grid};
use super::looks::font_index;
use super::records::{Joined, Record};
use super::sheet::Shared;
use crate::sheets::older::book::{Book, Links, Sheet};
use crate::sheets::older::bytes::Bytes;
use crate::sheets::older::formula::{Formulas, Offsets, Tokens, Version};
use crate::sheets::older::looks::{Font, Tone};
use crate::sheets::older::notes::Note;
use crate::sheets::xml::escape;
use crate::slides::ppt::media::{Stored, fill_record, pattern_of, pictures, read};
use crate::slides::ppt::props::{Look, Props, id};
use crate::slides::ppt::record::{Record as Shaped, record_at};
use crate::slides::ppt::shape::{Drawing, Item, Shape};
use crate::slides::ppt::{art, geometry, look};

/// Shapes that one sheet may have.
const MAX_SHAPES: usize = 50_000;
const NOTE: u16 = 0x19;
const CHART: u16 = 5;
const BUTTON: u16 = 7;
const PICTURE_OBJECT: u16 = 8;
const PICTURE_SHAPE: u16 = 75;

/// The text of a shape, and the fonts from some characters on.
struct Text {
    text: String,
    fonts: Vec<(usize, u16)>,
    flags: u16,
    rotation: u16,
}

/// What a shape is to Excel.
struct Object<'a> {
    /// How much of the drawing comes before it, which tells the shape it belongs to.
    place: usize,
    kind: u16,
    id: u16,
    flags: u16,
    /// Whether it is a file of another program.
    is_embedded: bool,
    /// The formula with the name of its macro.
    action: Option<&'a [u8]>,
    text: Option<Text>,
    /// Where the records of its chart start.
    chart: Option<usize>,
}

struct Place {
    row: u16,
    col: u16,
    is_shown: bool,
    object: u16,
    author: String,
}

#[derive(Default)]
pub struct Shapes<'a> {
    bytes: Vec<u8>,
    objects: Vec<Object<'a>>,
    notes: Vec<Place>,
    old_notes: Vec<(u16, u16, String)>,
}

impl<'a> Shapes<'a> {
    pub fn read(&mut self, record: Record<'a>, globals: &Globals) -> Option<()> {
        match record.kind {
            0xEC => self.bytes.extend(record.joined()),
            0x5D => {
                let object = read_object(record, self.bytes.len());
                // Long drawings go on after the objects in them.
                self.bytes.extend(record.pieces().skip(1).flatten());
                self.objects.push(object?);
            }
            0x1B6 => self.objects.last_mut()?.text = Some(read_text(record)?),
            0x1C if globals.text.is_old() => self.read_old_note(record, globals)?,
            0x1C => {
                let mut b = record.bytes();
                let (row, col, flags, object) = (b.u16()?, b.u16()?, b.u16()?, b.u16()?);
                let count = b.len16()?;
                self.notes.push(Place {
                    row,
                    col,
                    is_shown: flags & 2 != 0,
                    object,
                    author: globals.text.read(&mut b, count).unwrap_or_default(),
                });
            }
            _ => return None,
        }
        Some(())
    }

    /// Before Excel 97, notes had their text in the record and no box of their own.
    fn read_old_note(&mut self, record: Record<'_>, globals: &Globals) -> Option<()> {
        let mut b = record.bytes();
        let (row, col, _) = (b.u16()?, b.u16()?, b.u16()?);
        let count = b.0.len();
        let text = globals.text.read(&mut b, count)?;
        // Long texts go on in a record without a cell.
        if row == u16::MAX {
            self.old_notes.last_mut()?.2.push_str(&text);
        } else {
            self.old_notes.push((row, col, text));
        }
        Some(())
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
            && self.objects.is_empty()
            && self.notes.is_empty()
            && self.old_notes.is_empty()
    }

    /// The chart that starts here belongs to the object before it.
    pub fn add_chart(&mut self, place: usize) {
        if let Some(object) = self.objects.last_mut().filter(|o| o.kind == CHART) {
            object.chart = Some(place);
        }
    }

    /// Adds everything to the sheet.
    pub fn write(
        self,
        sheet: &mut Sheet,
        grid: &Grid,
        shared: &mut Shared<'_>,
        book: &mut Book,
    ) -> Result<(), String> {
        let globals = shared.globals;
        let root = record_at(&self.bytes, 0).map(|(r, _)| r);
        let left = std::cell::Cell::new(MAX_SHAPES * 4);
        let spend = |count: usize| {
            left.set(left.get().saturating_sub(count));
            left.get() > 0
        };
        let drawing = root
            .filter(|r| r.kind == 0xF002)
            .map(|r| Drawing::of(r, &spend))
            .unwrap_or_default();
        let group = record_at(&globals.drawings, 0).map(|(r, _)| r);
        let mut defaults = Props::default();
        for part in group.into_iter().flat_map(|g| g.children()) {
            if part.kind == 0xF00B {
                defaults.read(part);
            }
        }
        let start = self.bytes.as_ptr() as usize;
        let objects: HashMap<usize, &Object<'_>> =
            self.objects.iter().map(|o| (o.place, o)).collect();
        let writer = Writer {
            grid,
            globals,
            stream: shared.stream,
            objects,
            start,
            defaults,
            pictures: group.map(|g| pictures(g, &[])).unwrap_or_default(),
            store: RefCell::new(&mut *shared.pictures),
            links: RefCell::new(Links::default()),
            book: RefCell::new(book),
        };
        let mut boxes: HashMap<u16, (&Shape<'_>, Option<&Text>)> = HashMap::new();
        drawing.each(&mut |shape| {
            if let Some(object) = writer.object(shape).filter(|o| o.kind == NOTE) {
                boxes.insert(object.id, (shape, object.text.as_ref()));
            }
        });
        let old_notes = self.old_notes.iter().map(|(row, col, text)| Note {
            row: (*row).into(),
            col: (*col).into(),
            text: vec![(text.clone(), None)],
            ..Note::default()
        });
        let notes = self
            .notes
            .iter()
            .map(|note| writer.note(note, boxes.get(&note.object).copied()))
            .chain(old_notes)
            .collect();
        if globals.text.is_old() && !self.objects.is_empty() {
            let mut book = writer.book.borrow_mut();
            book.note("Pictures, shapes, and charts from before Excel 97 are left out.");
        }
        if self.objects.iter().any(|o| o.is_embedded) {
            let mut book = writer.book.borrow_mut();
            book.note("Files that were embedded in sheets are pictures now, and cannot be opened.");
        }
        let mut out = String::new();
        for item in &drawing.items {
            writer.anchored(item, &mut out);
        }
        let links = writer.links.into_inner();
        book.add_media(shared.pictures);
        if !out.is_empty() {
            book.add_shapes(sheet, &out, &links)?;
        }
        book.add_notes(sheet, notes, true);
        Ok(())
    }
}

/// The pictures that are in the new workbook already, by their place in memory.
#[derive(Default)]
pub struct Store {
    known: HashMap<usize, Option<String>>,
    count: usize,
    /// Pictures that the workbook does not have yet.
    new: Vec<(String, Stored)>,
}

impl Book {
    fn add_media(&mut self, store: &mut Store) {
        for (name, picture) in store.new.drain(..) {
            self.add_part(&name, picture.kind, picture.bytes);
        }
    }
}

fn read_object(record: Record<'_>, place: usize) -> Option<Object<'_>> {
    let mut b = record.bytes();
    let mut out = None;
    while let (Some(kind), Some(size)) = (b.u16(), b.len16()) {
        let mut part = Bytes(b.take(size.min(b.0.len()))?);
        match (kind, &mut out) {
            (0x15, None) => {
                out = Some(Object {
                    place,
                    kind: part.u16()?,
                    id: part.u16()?,
                    flags: part.u16()?,
                    is_embedded: false,
                    action: None,
                    text: None,
                    chart: None,
                });
            }
            (0x04, Some(object)) => {
                let count = part.len16()? & 0x7FFF;
                part.skip(4)?;
                object.action = part.take(count).filter(|f| !f.is_empty());
            }
            (0x09, Some(object)) => object.is_embedded = object.kind == PICTURE_OBJECT,
            // The rest of a list has no length that can be trusted.
            (0 | 0x13, _) => break,
            _ => {}
        }
    }
    out
}

fn read_text(record: Record<'_>) -> Option<Text> {
    let mut b = record.bytes();
    let (flags, rotation) = (b.u16()?, b.u16()?);
    b.skip(6)?;
    let (count, runs) = (b.u16()?, b.u16()?);
    let mut out = Text {
        text: String::new(),
        fonts: Vec::new(),
        flags,
        rotation,
    };
    if count == 0 {
        return Some(out);
    }
    let mut more = Joined::new(record.pieces().skip(1));
    let is_wide = more.u8()? & 1 != 0;
    out.text = more.text(count.into(), is_wide)?;
    for _ in 0..runs / 8 {
        let (Some(at), Some(font)) = (more.u16(), more.u16()) else {
            break;
        };
        more.skip(4);
        if at < count {
            out.fonts.push((at.into(), font));
        }
    }
    Some(out)
}

impl Text {
    /// The text in parts that have one font each.
    fn parts(&self) -> Vec<(String, Option<u16>)> {
        let units: Vec<u16> = self.text.encode_utf16().collect();
        let mut out = Vec::new();
        let mut from = 0;
        let mut font = None;
        let ends = self.fonts.iter().map(|(at, font)| (*at, Some(*font)));
        for (at, next) in ends.chain([(units.len(), None)]) {
            let at = at.clamp(from, units.len());
            if from < at {
                out.push((String::from_utf16_lossy(&units[from..at]), font));
            }
            from = at;
            font = next;
        }
        out
    }
}

struct Writer<'w, 'a> {
    grid: &'w Grid,
    globals: &'w Globals,
    stream: &'w [u8],
    objects: HashMap<usize, &'w Object<'w>>,
    start: usize,
    defaults: Props<'a>,
    pictures: Vec<Option<Shaped<'a>>>,
    store: RefCell<&'w mut Store>,
    links: RefCell<Links>,
    book: RefCell<&'w mut Book>,
}

impl look::Pictures for Writer<'_, '_> {
    fn fill_picture(&self, _: &str, look: &Look<'_, '_>) -> Option<String> {
        self.link(fill_record(&self.pictures, look)?)
    }

    fn pattern_name(&self, look: &Look<'_, '_>) -> Option<&'static str> {
        pattern_of(fill_record(&self.pictures, look)?)
    }
}

/// Where a shape is, in English Metric Units or in those of its group.
#[derive(Clone, Copy)]
struct Frame {
    left: f64,
    top: f64,
    width: f64,
    height: f64,
}

impl<'a> Writer<'_, 'a> {
    fn object(&self, shape: &Shape<'_>) -> Option<&Object<'_>> {
        let client = shape.client?;
        let end = (client.data.as_ptr() as usize + client.data.len()).checked_sub(self.start)?;
        self.objects.get(&end).copied()
    }

    fn look<'p>(&'p self, shape: &'p Shape<'a>) -> Look<'p, 'a> {
        Look {
            layers: vec![&shape.props, &self.defaults],
            palette: &self.globals.colors,
        }
    }

    fn link(&self, record: Shaped<'_>) -> Option<String> {
        let place = record.data.as_ptr() as usize;
        let mut store = self.store.borrow_mut();
        let known = store.known.get(&place).cloned();
        let part = known.unwrap_or_else(|| {
            let part = read(record).map(|picture| {
                store.count += 1;
                let name = format!("xl/media/image{}.{}", store.count, picture.extension);
                store.new.push((name.clone(), picture));
                name
            });
            store.known.insert(place, part.clone());
            part
        });
        let Some(part) = part else {
            let mut book = self.book.borrow_mut();
            book.note("Some pictures are left out because they cannot be read.");
            return None;
        };
        Some(self.links.borrow_mut().add("image", &part))
    }

    fn note(&self, note: &Place, shown: Option<(&Shape<'a>, Option<&Text>)>) -> Note {
        let text = shown.and_then(|s| s.1);
        let parts = text.map(Text::parts).unwrap_or_default();
        let text = parts
            .into_iter()
            .map(|(text, font)| {
                let font = font.and_then(|f| self.font(f));
                (text, font.map(|f| f.element("rPr", "rFont")))
            })
            .collect();
        let shape = shown.map(|s| s.0);
        let corners = shape
            .and_then(|s| s.client_anchor)
            .and_then(|a| self.grid.corners(a.data));
        let fill = shape.and_then(|shape| {
            let look = self.look(shape);
            let value = look.get(id::FILL_COLOR)?;
            let [r, g, b, flags] = value.to_le_bytes();
            match flags {
                0 => Some([r, g, b]),
                8 => self.globals.colors.get(usize::from(r)).copied(),
                _ => None,
            }
        });
        Note {
            row: note.row.into(),
            col: note.col.into(),
            author: note.author.clone(),
            text,
            is_shown: note.is_shown,
            place: corners.map(|[from, to]| {
                let ([a, b, c, d], [e, f, g, h]) = (from.pixels(), to.pixels());
                [a, b, c, d, e, f, g, h]
            }),
            fill,
        }
    }

    fn font(&self, number: u16) -> Option<&Font> {
        self.globals.looks.fonts.get(font_index(number))
    }

    /// A shape directly on the sheet, with what is in it.
    fn anchored(&self, item: &Item<'a>, out: &mut String) {
        let shape = item.shape();
        if shape.is_deleted() || shape.is_background() {
            return;
        }
        let Some(anchor) = shape.client_anchor else {
            return;
        };
        let Some([from, to]) = self.grid.corners(anchor.data) else {
            return;
        };
        let frame = self.frame(from, to, shape);
        let mut inner = String::new();
        self.item(item, frame, 1.0, &mut inner);
        if inner.is_empty() {
            return;
        }
        let moves = match anchor.data.first().unwrap_or(&0) & 3 {
            0 => "twoCell",
            2 => "oneCell",
            _ => "absolute",
        };
        let _ = write!(
            out,
            r#"<xdr:twoCellAnchor editAs="{moves}">{}{}{inner}<xdr:clientData/></xdr:twoCellAnchor>"#,
            from.to_xml("from"),
            to.to_xml("to"),
        );
    }

    fn frame(&self, from: Corner, to: Corner, shape: &Shape<'_>) -> Frame {
        let (left, top) = self.grid.point(from);
        let (right, bottom) = self.grid.point(to);
        let frame = Frame {
            left,
            top,
            width: (right - left).max(0.0),
            height: (bottom - top).max(0.0),
        };
        // Shapes on their side are stored as they look then.
        if matches!(shape.rotation(), 45.0..135.0 | 225.0..315.0) {
            Frame {
                left: frame.left + (frame.width - frame.height) / 2.0,
                top: frame.top + (frame.height - frame.width) / 2.0,
                width: frame.height,
                height: frame.width,
            }
        } else {
            frame
        }
    }

    /// `scale` is how many English Metric Units one unit of the frame has, for sizes of letters.
    fn item(&self, item: &Item<'a>, frame: Frame, scale: f64, out: &mut String) {
        let (shape, members) = match item {
            Item::Shape(shape) => return self.shape(shape, frame, scale, out),
            Item::Group(shape, members) => (shape, members),
        };
        let Some(space) = shape.space.filter(|_| !shape.is_deleted()) else {
            return;
        };
        let mut inner = String::new();
        let scale = scale * frame.width / f64::from(space.width().max(1));
        for member in members {
            let own = member.shape();
            // Groups inside of others have their place among the members too.
            let Some(area) = own.area() else { continue };
            let frame = Frame {
                left: area.left.into(),
                top: area.top.into(),
                width: area.width().into(),
                height: area.height().into(),
            };
            self.item(member, frame, scale, &mut inner);
        }
        if inner.is_empty() {
            return;
        }
        let _ = write!(
            out,
            r#"<xdr:grpSp><xdr:nvGrpSpPr>{}<xdr:cNvGrpSpPr/></xdr:nvGrpSpPr><xdr:grpSpPr>{}<a:chOff x="{}" y="{}"/><a:chExt cx="{}" cy="{}"/></a:xfrm></xdr:grpSpPr>{inner}</xdr:grpSp>"#,
            self.name(shape, "Group"),
            placed(shape, frame),
            space.left,
            space.top,
            space.width(),
            space.height()
        );
    }

    fn shape(&self, shape: &Shape<'a>, frame: Frame, scale: f64, out: &mut String) {
        if shape.is_deleted() {
            return;
        }
        let object = self.object(shape);
        let kind = object.map_or(0, |o| o.kind);
        if kind == NOTE {
            return;
        }
        if kind == CHART {
            let place = object.and_then(|o| o.chart);
            if let Some(xml) = place.and_then(|p| self.chart(p, shape, frame)) {
                out.push_str(&xml);
            }
            return;
        }
        // Form controls, some of which Excel makes itself for lists of values and for filters.
        if matches!(kind, 0x0B..=0x14) {
            let is_own = object.is_some_and(|o| o.flags & 0x100 == 0);
            if is_own {
                let mut book = self.book.borrow_mut();
                book.note("Form controls are now plain shapes, or left out when they had no text.");
            }
            if !is_own || object.is_none_or(|o| o.text.is_none()) {
                return;
            }
        }
        let look = self.look(shape);
        if shape.kind == PICTURE_SHAPE {
            if let Some(xml) = self.picture(shape, &look, frame, object) {
                out.push_str(&xml);
            }
            return;
        }
        let action = object.and_then(|o| self.action(o)).unwrap_or_default();
        let is_text_art = matches!(shape.kind, 24..=31 | 136..=175);
        if is_text_art && let Some(text) = look.own().text(id::ART_TEXT) {
            let surface = look::surface(self, "", &look, shape.kind, false);
            let points = |v: f64| v * scale / 12_700.0;
            let size = (points(frame.width), points(frame.height));
            let _ = write!(
                out,
                r#"<xdr:sp macro="{action}" textlink=""><xdr:nvSpPr>{}<xdr:cNvSpPr/></xdr:nvSpPr><xdr:spPr>{}</a:xfrm>{RECTANGLE}<a:noFill/></xdr:spPr><xdr:txBody>{}</xdr:txBody></xdr:sp>"#,
                self.name(shape, "WordArt"),
                placed(shape, frame),
                art::body(&look, shape.kind, &text, size, &surface.xml)
            );
            return;
        }
        let text = object.and_then(|o| o.text.as_ref());
        let is_line = matches!(shape.kind, 20 | 32..=40);
        if is_line && text.is_none() {
            let _ = write!(
                out,
                r#"<xdr:cxnSp macro="{action}"><xdr:nvCxnSpPr>{}<xdr:cNvCxnSpPr/></xdr:nvCxnSpPr><xdr:spPr>{}</a:xfrm>{}{}{}</xdr:spPr></xdr:cxnSp>"#,
                self.name(shape, "Line"),
                placed(shape, frame),
                geometry::to_xml(shape.kind, &look, frame.width, frame.height),
                look::line(&look, shape.kind),
                look::shadow(&look).unwrap_or_default()
            );
            return;
        }
        let is_control = matches!(kind, BUTTON | 0x0B..=0x14);
        let surface = match kind {
            BUTTON => BUTTON_LOOK.to_owned(),
            _ if is_control => "<a:noFill/><a:ln><a:noFill/></a:ln>".to_owned(),
            _ => look::surface(self, "", &look, shape.kind, false).xml,
        };
        let geometry = if is_control {
            RECTANGLE.to_owned()
        } else {
            geometry::to_xml(shape.kind, &look, frame.width, frame.height)
        };
        let (label, text_box) = match shape.kind {
            _ if kind == BUTTON => ("Button", ""),
            202 => ("Text Box", r#" txBox="1""#),
            1 => ("Rectangle", ""),
            3 => ("Oval", ""),
            0 => ("Freeform", ""),
            _ => ("Shape", ""),
        };
        let _ = write!(
            out,
            r#"<xdr:sp macro="{action}" textlink=""><xdr:nvSpPr>{}<xdr:cNvSpPr{text_box}/></xdr:nvSpPr><xdr:spPr>{}</a:xfrm>{geometry}{surface}</xdr:spPr>{}</xdr:sp>"#,
            self.name(shape, label),
            placed(shape, frame),
            text.map(|t| self.text_body(t, &look)).unwrap_or_default()
        );
    }

    fn picture(
        &self,
        shape: &Shape<'a>,
        look: &Look<'_, 'a>,
        frame: Frame,
        object: Option<&Object<'_>>,
    ) -> Option<String> {
        let number = look.get(id::PICTURE)? as usize;
        let record = (*self.pictures.get(number.checked_sub(1)?)?)?;
        let rel = self.link(record)?;
        let action = object.and_then(|o| self.action(o)).unwrap_or_default();
        Some(format!(
            r#"<xdr:pic macro="{action}"><xdr:nvPicPr>{}<xdr:cNvPicPr><a:picLocks noChangeAspect="1"/></xdr:cNvPicPr></xdr:nvPicPr>{}<xdr:spPr>{}</a:xfrm>{RECTANGLE}{}</xdr:spPr></xdr:pic>"#,
            self.name(shape, "Picture"),
            look::picture_fill(look, &rel, "xdr"),
            placed(shape, frame),
            look::surface(self, "", look, shape.kind, false).xml
        ))
    }

    fn chart(&self, place: usize, shape: &Shape<'a>, frame: Frame) -> Option<String> {
        let mut book = self.book.borrow_mut();
        let part = chart::add(self.stream, place, self.globals, &mut book)?;
        let rel = self.links.borrow_mut().add("chart", &part);
        Some(format!(
            r#"<xdr:graphicFrame macro=""><xdr:nvGraphicFramePr>{}<xdr:cNvGraphicFramePr/></xdr:nvGraphicFramePr>{}</xdr:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" r:id="{rel}"/></a:graphicData></a:graphic></xdr:graphicFrame>"#,
            self.name(shape, "Chart"),
            placed(shape, frame).replacen("<a:xfrm", "<xdr:xfrm", 1)
        ))
    }

    /// The macro that a click on the shape runs.
    fn action(&self, object: &Object<'_>) -> Option<String> {
        let formulas = Formulas {
            version: Version::Xls,
            names: &self.globals.links,
        };
        let tokens = Tokens {
            tokens: object.action?,
            extra: &[],
        };
        let name = formulas.text(tokens, (0, 0), Offsets::Marked)?;
        // A macro in another workbook keeps the number of that workbook.
        Some(if name.starts_with('[') {
            escape(&name)
        } else {
            format!("[0]!{}", escape(&name))
        })
    }

    fn name(&self, shape: &Shape<'a>, kind: &str) -> String {
        let number = shape.id.max(1);
        let name = shape.props.text(id::NAME);
        let name = name.unwrap_or_else(|| format!("{kind} {}", number % 1_024));
        let mut more = String::new();
        if let Some(words) = shape.props.text(id::DESCRIPTION) {
            let _ = write!(more, r#" descr="{}""#, escape(&words));
        }
        if self.look(shape).flag(id::SHAPE_FLAGS, 1) == Some(true) {
            more.push_str(r#" hidden="1""#);
        }
        format!(
            r#"<xdr:cNvPr id="{number}" name="{}"{more}/>"#,
            escape(&name)
        )
    }

    fn text_body(&self, text: &Text, look: &Look<'_, '_>) -> String {
        let inset = |id: u16, usual: i32| look.int(id).unwrap_or(usual).clamp(0, 9_525_000);
        let anchor = match text.flags >> 4 & 7 {
            2 => "ctr",
            3 => "b",
            4 | 7 => "just",
            _ => "t",
        };
        let align = match text.flags >> 1 & 7 {
            2 => "ctr",
            3 => "r",
            4 => "just",
            7 => "dist",
            _ => "l",
        };
        let turn = match text.rotation {
            1 => "wordArtVert",
            2 => "vert270",
            3 => "vert",
            _ => "horz",
        };
        let wrap = if look.get(id::WRAP) == Some(2) {
            "none"
        } else {
            "square"
        };
        let mut out = format!(
            r#"<xdr:txBody><a:bodyPr vertOverflow="clip" vert="{turn}" wrap="{wrap}" lIns="{}" tIns="{}" rIns="{}" bIns="{}" anchor="{anchor}"/><a:lstStyle/>"#,
            inset(id::TEXT_LEFT, 91_440),
            inset(id::TEXT_TOP, 45_720),
            inset(id::TEXT_RIGHT, 91_440),
            inset(id::TEXT_BOTTOM, 45_720)
        );
        let start = format!(r#"<a:p><a:pPr algn="{align}"/>"#);
        out.push_str(&start);
        for (own, font) in text.parts() {
            let font = font.and_then(|f| self.font(f));
            let look = font
                .map(|f| run_look("a:rPr", f, &self.globals.colors))
                .unwrap_or_default();
            for (i, line) in own.split('\n').enumerate() {
                if i > 0 {
                    let _ = write!(out, "</a:p>{start}");
                }
                if !line.is_empty() {
                    let line = escape(line.trim_end_matches('\r'));
                    let _ = write!(out, "<a:r>{look}<a:t>{line}</a:t></a:r>");
                }
            }
        }
        out.push_str("</a:p></xdr:txBody>");
        out
    }
}

const RECTANGLE: &str = r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom>"#;
/// The look of a button, which Windows drew in the older versions.
const BUTTON_LOOK: &str = r#"<a:solidFill><a:srgbClr val="F0F0F0"/></a:solidFill><a:ln w="9525"><a:solidFill><a:srgbClr val="808080"/></a:solidFill></a:ln>"#;

fn placed(shape: &Shape<'_>, frame: Frame) -> String {
    let mut turned = String::new();
    let rotation = geometry::turn(shape.rotation());
    if rotation != 0 {
        let _ = write!(turned, r#" rot="{rotation}""#);
    }
    let (flips_across, flips_down) = shape.flips();
    if flips_across {
        turned.push_str(r#" flipH="1""#);
    }
    if flips_down {
        turned.push_str(r#" flipV="1""#);
    }
    format!(
        r#"<a:xfrm{turned}><a:off x="{:.0}" y="{:.0}"/><a:ext cx="{:.0}" cy="{:.0}"/>"#,
        frame.left, frame.top, frame.width, frame.height
    )
}

/// The font of some text in a shape.
pub fn run_look(tag: &str, font: &Font, palette: &[[u8; 3]]) -> String {
    let mut out = format!(
        r#"<{tag} lang="en-US" sz="{:.0}""#,
        (font.size * 100.0).clamp(100.0, 400_000.0)
    );
    let _ = write!(
        out,
        r#" b="{}" i="{}""#,
        u8::from(font.bold),
        u8::from(font.italic)
    );
    match font.underline {
        1 | 0x21 => out.push_str(r#" u="sng""#),
        2 | 0x22 => out.push_str(r#" u="dbl""#),
        _ => {}
    }
    if font.strike {
        out.push_str(r#" strike="sngStrike""#);
    }
    match font.script {
        1 => out.push_str(r#" baseline="30000""#),
        2 => out.push_str(r#" baseline="-25000""#),
        _ => {}
    }
    out.push('>');
    if let Some(Tone::Indexed(index)) = font.color.map(|c| c.tone)
        && let Some([r, g, b]) = palette.get(index as usize)
    {
        let _ = write!(
            out,
            r#"<a:solidFill><a:srgbClr val="{r:02X}{g:02X}{b:02X}"/></a:solidFill>"#
        );
    }
    if !font.name.is_empty() {
        let name = escape(&font.name);
        let _ = write!(
            out,
            r#"<a:latin typeface="{name}"/><a:cs typeface="{name}"/>"#
        );
    }
    let _ = write!(out, "</{tag}>");
    out
}

/// The drawing that is one chart, for a sheet that is nothing else.
pub fn whole_chart(rel: &str) -> String {
    format!(
        r#"<xdr:absoluteAnchor><xdr:pos x="0" y="0"/><xdr:ext cx="8600000" cy="5900000"/><xdr:graphicFrame macro=""><xdr:nvGraphicFramePr><xdr:cNvPr id="2" name="Chart 1"/><xdr:cNvGraphicFramePr/></xdr:nvGraphicFramePr><xdr:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/></xdr:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" r:id="{rel}"/></a:graphicData></a:graphic></xdr:graphicFrame><xdr:clientData/></xdr:absoluteAnchor>"#
    )
}
