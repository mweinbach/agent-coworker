//! Comments and the file's own properties, such as its title and author.

use std::fmt::Write as _;

use super::masters::PRESENTATION;
use super::record::{Record, u16_at, u32_at};
use super::{Book, extension};
use crate::slides::edit::XMLNS;
use crate::slides::xml::escape;

const COMMENT: u16 = 0x2ee0;
const COMMENT_ATOM: u16 = 0x2ee1;

/// Everyone who wrote a comment, with their initials and number of comments.
#[derive(Default)]
pub struct Authors(Vec<(String, String, u32)>);

impl Authors {
    fn number(&mut self, name: String, initials: String) -> (usize, u32) {
        let at = self.0.iter().position(|a| a.0 == name).unwrap_or_else(|| {
            self.0.push((name, initials, 0));
            self.0.len() - 1
        });
        self.0[at].2 += 1;
        (at, self.0[at].2)
    }

    pub fn finish(self, book: &Book<'_>) -> Result<(), String> {
        const PART: &str = "ppt/commentAuthors.xml";
        if self.0.is_empty() {
            return Ok(());
        }
        let mut out = format!("<p:cmAuthorLst {XMLNS}>");
        for (i, (name, initials, last)) in self.0.iter().enumerate() {
            let _ = write!(
                out,
                r#"<p:cmAuthor id="{i}" name="{}" initials="{}" lastIdx="{last}" clrIdx="{i}"/>"#,
                escape(name),
                escape(initials)
            );
        }
        out.push_str("</p:cmAuthorLst>");
        let mut parts = book.parts.borrow_mut();
        parts.add(
            PART,
            &format!("{PRESENTATION}.commentAuthors+xml"),
            out.into_bytes(),
        )?;
        parts.relate("ppt/presentation.xml", "commentAuthors", PART);
        Ok(())
    }
}

/// Writes the comments on one slide.
pub fn comments(
    book: &Book<'_>,
    slide: Record<'_>,
    part: &str,
    number: usize,
    authors: &mut Authors,
) -> Result<(), String> {
    let mut list = String::new();
    let tag = extension(slide, "___PPT10");
    for comment in tag.into_iter().flat_map(|t| t.named(COMMENT)) {
        let Some(atom) = comment.child(COMMENT_ATOM) else {
            continue;
        };
        if !book.spend(1) {
            break;
        }
        let name = comment.string(0).unwrap_or_default();
        let (author, count) = authors.number(name, comment.string(2).unwrap_or_default());
        let _ = write!(
            list,
            r#"<p:cm authorId="{author}"{} idx="{count}"><p:pos x="{}" y="{}"/><p:text>{}</p:text></p:cm>"#,
            time(atom).unwrap_or_default(),
            atom.i32(20).unwrap_or(0),
            atom.i32(24).unwrap_or(0),
            escape(&comment.string(1).unwrap_or_default())
        );
    }
    if list.is_empty() {
        return Ok(());
    }
    let name = format!("ppt/comments/comment{number}.xml");
    let source = format!("<p:cmLst {XMLNS}>{list}</p:cmLst>");
    let mut parts = book.parts.borrow_mut();
    parts.add(
        &name,
        &format!("{PRESENTATION}.comments+xml"),
        source.into_bytes(),
    )?;
    parts.relate(part, "comments", &name);
    Ok(())
}

/// When a comment was written.
fn time(atom: Record<'_>) -> Option<String> {
    let field = |i: usize| atom.u16(4 + i * 2).map(u32::from);
    // The third field is the day of the week.
    let date =
        chrono::NaiveDate::from_ymd_opt(i32::try_from(field(0)?).ok()?, field(1)?, field(3)?)?;
    let time = date.and_hms_milli_opt(field(4)?, field(5)?, field(6)?, field(7)?)?;
    Some(format!(r#" dt="{}""#, time.format("%Y-%m-%dT%H:%M:%S%.3f")))
}

enum Value {
    Text(String),
    /// A moment in tenths of a microsecond since 1601.
    Time(u64),
}

/// The properties of a file, by number.
fn read_properties(data: &[u8]) -> Vec<(u32, Value)> {
    let Some(section) = u32_at(data, 44).and_then(|at| data.get(at as usize..)) else {
        return Vec::new();
    };
    let count = u32_at(section, 4).unwrap_or(0).min(256) as usize;
    let places = (0..count).filter_map(|i| {
        let id = u32_at(section, 8 + i * 8)?;
        let at = u32_at(section, 12 + i * 8)? as usize;
        Some((id, section.get(at..)?))
    });
    let page = places
        .clone()
        .find(|(id, _)| *id == 1)
        .and_then(|(_, value)| u16_at(value, 4))
        .unwrap_or(1_252);
    places
        .filter_map(|(id, value)| {
            let length = u32_at(value, 4)? as usize;
            let read = match u32_at(value, 0)? {
                30 => decode(value.get(8..8usize.checked_add(length)?)?, page)?,
                31 => super::record::utf16(value.get(8..8usize.checked_add(length * 2)?)?),
                64 => {
                    let high = u64::from(u32_at(value, 8)?);
                    return Some((id, Value::Time(high << 32 | length as u64)));
                }
                _ => return None,
            };
            Some((id, Value::Text(read)))
        })
        .collect()
}

/// Text in one of the code pages that can be read without tables.
fn decode(bytes: &[u8], page: u16) -> Option<String> {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    match page {
        1_200 => Some(super::record::utf16(bytes)),
        65_001 => Some(String::from_utf8_lossy(&bytes[..end]).into_owned()),
        1_252 | 28_591 => Some(bytes[..end].iter().map(|b| char::from(*b)).collect()),
        _ if bytes[..end].is_ascii() => Some(String::from_utf8_lossy(&bytes[..end]).into_owned()),
        _ => None,
    }
}

pub fn properties(book: &Book<'_>) -> Result<(), String> {
    const PART: &str = "docProps/core.xml";
    let mut out = String::from(
        r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
    );
    for (id, value) in read_properties(&book.source.summary) {
        let _ = match (id, value) {
            (12 | 13, Value::Time(ticks)) => {
                let name = if id == 12 { "created" } else { "modified" };
                // 1601 is this many seconds before 1970.
                let seconds = i64::try_from(ticks / 10_000_000).unwrap_or(0) - 11_644_473_600;
                match chrono::DateTime::from_timestamp(seconds, 0).filter(|_| ticks != 0) {
                    Some(time) => write!(
                        out,
                        r#"<dcterms:{name} xsi:type="dcterms:W3CDTF">{}</dcterms:{name}>"#,
                        time.format("%Y-%m-%dT%H:%M:%SZ")
                    ),
                    None => Ok(()),
                }
            }
            (_, Value::Text(text)) => {
                let name = match id {
                    2 => "dc:title",
                    3 => "dc:subject",
                    4 => "dc:creator",
                    5 => "cp:keywords",
                    6 => "dc:description",
                    8 => "cp:lastModifiedBy",
                    _ => continue,
                };
                if text.is_empty() {
                    continue;
                }
                write!(out, "<{name}>{}</{name}>", escape(&text))
            }
            _ => Ok(()),
        };
    }
    out.push_str("</cp:coreProperties>");
    let mut parts = book.parts.borrow_mut();
    parts.add(
        PART,
        "application/vnd.openxmlformats-package.core-properties+xml",
        out.into_bytes(),
    )?;
    parts.relate(
        "",
        "http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties",
        PART,
    );
    Ok(())
}
