//! Links from cells to the web, to files, and to places in the workbook.

use super::book::Sheet;
use super::bytes::Bytes;
use crate::sheets::model::Area;
use crate::sheets::xml::Element;

const URL: [u8; 16] = [
    0xE0, 0xC9, 0xEA, 0x79, 0xF9, 0xBA, 0xCE, 0x11, 0x8C, 0x82, 0x00, 0xAA, 0x00, 0x4B, 0xA9, 0x0B,
];
const FILE: [u8; 16] = [
    0x03, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];

#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub area: Area,
    pub address: Option<String>,
    /// A place in the workbook or in the file that the link leads to.
    pub place: Option<String>,
    pub shown: Option<String>,
    pub tip: Option<String>,
}

fn text(b: &mut Bytes<'_>) -> Option<String> {
    let count = b.len32()?;
    let text = b.wide(count)?;
    Some(until_end(&text))
}

fn until_end(text: &str) -> String {
    text.split('\0').next().unwrap_or_default().to_owned()
}

impl Link {
    /// Reads a link the way that the older formats of Office share.
    pub fn read(area: Area, b: &mut Bytes<'_>) -> Option<Self> {
        b.skip(4)?;
        let flags = b.u32()?;
        let on = |bit: u32| flags >> bit & 1 != 0;
        let shown = if on(4) { Some(text(b)?) } else { None };
        if on(7) {
            text(b)?;
        }
        let address = if !on(0) {
            None
        } else if on(8) {
            Some(text(b)?)
        } else {
            Some(read_target(b)?)
        };
        let place = if on(3) { Some(text(b)?) } else { None };
        Some(Self {
            area,
            address: address.filter(|a| !a.is_empty()),
            place: place.filter(|p| !p.is_empty()),
            shown,
            tip: None,
        })
    }
}

fn read_target(b: &mut Bytes<'_>) -> Option<String> {
    let kind: [u8; 16] = b.take(16)?.try_into().ok()?;
    if kind == URL {
        let size = b.len32()?;
        let mut own = Bytes(b.take(size)?);
        return own.wide(size / 2).map(|t| until_end(&t));
    }
    if kind != FILE {
        return None;
    }
    let ups = b.u16()?;
    let size = b.len32()?;
    let narrow = b.narrow(size)?;
    b.skip(24)?;
    let more = b.len32()?;
    let mut path = until_end(&narrow);
    if more > 0 {
        let mut own = Bytes(b.take(more)?);
        let size = own.len32()?;
        own.skip(2)?;
        path = until_end(&own.wide(size / 2)?);
    }
    let is_full = path.starts_with("\\\\") || path.as_bytes().get(1) == Some(&b':');
    let path = path.replace(' ', "%20");
    Some(if is_full {
        format!("file:///{path}")
    } else {
        format!(
            "{}{}",
            "../".repeat(ups.min(32).into()),
            path.replace('\\', "/")
        )
    })
}

/// Adds links to a sheet.
pub fn add_links(sheet: &mut Sheet, links: Vec<Link>) {
    let mut list = Element::new("hyperlinks");
    for link in links {
        if link.address.is_none() && link.place.is_none() {
            continue;
        }
        let mut e = Element::new("hyperlink").with("ref", link.area);
        if let Some(address) = &link.address {
            let id = sheet.links.add_outside("hyperlink", address);
            e.set_attr("r:id", &id);
        }
        for (name, text) in [
            ("location", &link.place),
            ("tooltip", &link.tip),
            ("display", &link.shown),
        ] {
            if let Some(text) = text.as_ref().filter(|t| !t.is_empty()) {
                e.set_attr(name, text);
            }
        }
        list.push(e);
    }
    sheet.add_list(list, false);
}
