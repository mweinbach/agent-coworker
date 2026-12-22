//! Embedded objects such as charts and equations, sounds, and movies.

use std::collections::HashMap;
use std::io::Read as _;

use super::emu;
use super::links::address;
use super::record::Record;
use super::remarks::Remark;
use super::shape::Shape;
use super::sheet::{RECTANGLE, Sheet};
use crate::slides::xml::escape;
use crate::zip_guard::MAX_OOXML_ENTRY_BYTES;

pub const REFERENCE: u16 = 3009;
const EMBEDDED: u16 = 4044;
const LINKED: u16 = 4046;
const CONTROL: u16 = 4078;
const OBJECT_ATOM: u16 = 4035;
const MEDIA_ATOM: u16 = 4100;
const VIDEO: u16 = 4101;
const AVI_MOVIE: u16 = 4102;
const MCI_MOVIE: u16 = 4103;
const WAVE_EMBEDDED: u16 = 4111;
const WAVE_LINKED: u16 = 4112;
const WAVE_ATOM: u16 = 4115;

const OLE_TYPE: &str = "application/vnd.openxmlformats-officedocument.oleObject";

pub enum Object {
    Embedded {
        name: String,
        program: String,
        /// Where the object's own file is.
        place: u32,
    },
    /// An object in another file.
    Linked,
    Control,
    Sound(u32),
    SoundFile(String),
    Movie(String),
}

/// Everything that shapes can show, by number.
pub fn read(list: Record<'_>) -> HashMap<u32, Object> {
    let mut out = HashMap::new();
    for item in list.children() {
        let atom = |kind: u16| item.child(kind);
        let found = match item.kind {
            EMBEDDED | LINKED | CONTROL => atom(OBJECT_ATOM).and_then(|atom| {
                let object = match item.kind {
                    EMBEDDED => Object::Embedded {
                        name: item.string(1).unwrap_or_default(),
                        program: item.string(2).unwrap_or_default(),
                        place: atom.u32(16)?,
                    },
                    LINKED => Object::Linked,
                    _ => Object::Control,
                };
                Some((atom.u32(8)?, object))
            }),
            AVI_MOVIE | MCI_MOVIE => atom(VIDEO).and_then(|video| {
                let number = video.child(MEDIA_ATOM)?.u32(0)?;
                let path = video
                    .children()
                    .find(|r| r.kind == super::record::CSTRING)
                    .map(|r| r.text())?;
                Some((number, Object::Movie(path)))
            }),
            WAVE_EMBEDDED => atom(MEDIA_ATOM)
                .and_then(|media| Some((media.u32(0)?, Object::Sound(atom(WAVE_ATOM)?.u32(0)?)))),
            WAVE_LINKED => atom(MEDIA_ATOM).and_then(|media| {
                let path = item
                    .children()
                    .find(|r| r.kind == super::record::CSTRING)
                    .map(|r| r.text())?;
                Some((media.u32(0)?, Object::SoundFile(path)))
            }),
            _ => None,
        };
        out.extend(found);
    }
    out
}

/// The file inside an embedded object.
fn contents(record: Record<'_>) -> Option<Vec<u8>> {
    let bytes = if record.instance == 1 {
        let mut out = Vec::new();
        flate2::read::ZlibDecoder::new(record.data.get(4..)?)
            .take(MAX_OOXML_ENTRY_BYTES as u64)
            .read_to_end(&mut out)
            .ok()?;
        out
    } else {
        record.data.to_vec()
    };
    super::is_compound_file(&bytes).then_some(bytes)
}

/// A shape that shows an object, or nothing when it is an ordinary one.
pub fn to_xml<'a>(sheet: &Sheet<'_, 'a>, shape: &Shape<'a>) -> Option<String> {
    let book = sheet.book;
    let number = shape.client_child(REFERENCE)?.u32(0)?;
    let look = sheet.masters.look(shape);
    let outside = |kind: &str, path: &str| {
        let url = address(path, "")?;
        let mut parts = book.parts.borrow_mut();
        Some(parts.relate_outside(sheet.part, kind, &url))
    };
    let media = match book.objects.get(&number)? {
        Object::Embedded {
            name,
            program,
            place,
        } => return embedded(sheet, shape, name, program, *place),
        Object::Linked => {
            book.remarks.add(Remark::LinkedObjects);
            return None;
        }
        Object::Control => {
            book.remarks.add(Remark::Controls);
            return None;
        }
        Object::Sound(sound) => {
            let (rel, name) = book.sound(sheet.part, *sound)?;
            format!(
                r#"<a:wavAudioFile r:embed="{rel}" name="{}"/>"#,
                escape(&name)
            )
        }
        Object::SoundFile(path) => {
            book.remarks.add(Remark::LinkedSounds);
            format!(r#"<a:audioFile r:link="{}"/>"#, outside("audio", path)?)
        }
        Object::Movie(path) => {
            book.remarks.add(Remark::LinkedMovies);
            format!(r#"<a:videoFile r:link="{}"/>"#, outside("video", path)?)
        }
    };
    sheet.picture_with(shape, &look, &media)
}

fn embedded<'a>(
    sheet: &Sheet<'_, 'a>,
    shape: &Shape<'a>,
    name: &str,
    program: &str,
    place: u32,
) -> Option<String> {
    let book = sheet.book;
    let area = shape.area()?;
    let look = sheet.masters.look(shape);
    let picture = sheet.picture_fill(&look)?;
    let bytes = contents(book.source.object(place)?)?;
    let part = {
        let mut stored = book.embedded.borrow_mut();
        let next = stored.len() + 1;
        match stored.get(&place) {
            Some(part) => part.clone(),
            None => {
                let part = format!("ppt/embeddings/oleObject{next}.bin");
                let mut parts = book.parts.borrow_mut();
                parts.add(&part, OLE_TYPE, bytes).ok()?;
                stored.insert(place, part.clone());
                part
            }
        }
    };
    let rel = book
        .parts
        .borrow_mut()
        .relate(sheet.part, "oleObject", &part);
    let role = sheet.place(shape).map(|p| p.to_xml()).unwrap_or_default();
    let frame = format!(
        r#"<a:off x="{}" y="{}"/><a:ext cx="{}" cy="{}"/>"#,
        emu(area.left),
        emu(area.top),
        emu(area.width()),
        emu(area.height())
    );
    let surface = super::look::surface(book, sheet.part, &look, shape.kind, false);
    let label = if program.contains("Chart") {
        "Chart"
    } else {
        "Object"
    };
    Some(format!(
        r#"<p:graphicFrame><p:nvGraphicFramePr>{}<p:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect="1"/></p:cNvGraphicFramePr><p:nvPr>{role}</p:nvPr></p:nvGraphicFramePr><p:xfrm>{frame}</p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/presentationml/2006/ole"><p:oleObj name="{}" r:id="{rel}" imgW="{}" imgH="{}" progId="{}"><p:embed/><p:pic><p:nvPicPr><p:cNvPr id="0" name=""/><p:cNvPicPr/><p:nvPr/></p:nvPicPr>{picture}<p:spPr><a:xfrm>{frame}</a:xfrm>{RECTANGLE}{}</p:spPr></p:pic></p:oleObj></a:graphicData></a:graphic></p:graphicFrame>"#,
        sheet.name(shape, label),
        escape(name),
        emu(area.width()),
        emu(area.height()),
        escape(program),
        surface.xml
    ))
}
