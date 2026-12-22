//! How the parts of a chart are drawn: lines, fills, and text.

use std::fmt::Write as _;

use super::{Node, Writer, kind};
use crate::sheets::older::bytes::Bytes;
use crate::sheets::older::xls::drawing::run_look;
use crate::sheets::older::xls::looks::font_index;
use crate::sheets::xml::{Document, escape};
use crate::slides::ppt::look::{self, Fill};
use crate::slides::ppt::media::{fill_record, pattern_of};
use crate::slides::ppt::props::{Look, Props};
use crate::slides::ppt::record::records;

/// What a part looks like when the chart leaves that to Excel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Usual {
    Chart,
    Plot,
    /// Text, which has no box then.
    Text,
    /// A bar, slice, or area with the number of its series or point.
    Filled(usize),
    /// A line with the number of its series.
    Line(usize),
}

/// The colors that Excel gives one series after the other, as numbers of the palette.
fn series_color(usual: Usual) -> usize {
    match usual {
        Usual::Filled(i) => (16 + i) % 56 + 8,
        Usual::Line(i) => (24 + i) % 56 + 8,
        Usual::Chart | Usual::Plot | Usual::Text => 9,
    }
}

const PATTERNS: [&str; 17] = [
    "pct50", "pct75", "pct25", "dkHorz", "dkVert", "dkDnDiag", "dkUpDiag", "smCheck", "trellis",
    "ltHorz", "ltVert", "ltDnDiag", "ltUpDiag", "smGrid", "openDmnd", "pct10", "pct5",
];

pub fn solid([r, g, b]: [u8; 3]) -> String {
    format!(r#"<a:solidFill><a:srgbClr val="{r:02X}{g:02X}{b:02X}"/></a:solidFill>"#)
}

fn read_rgb(b: &mut Bytes<'_>) -> Option<[u8; 3]> {
    let [r, g, b, _] = b.u32()?.to_le_bytes();
    Some([r, g, b])
}

/// The pictures that a fill brings along.
struct Own<'w>(&'w std::cell::Cell<bool>);

impl look::Pictures for Own<'_> {
    fn fill_picture(&self, _: &str, _: &Look<'_, '_>) -> Option<String> {
        self.0.set(true);
        None
    }

    fn pattern_name(&self, look: &Look<'_, '_>) -> Option<&'static str> {
        pattern_of(fill_record(&[], look)?)
    }
}

/// The content of a record with XML that Excel 2007 and later add, when it needs nothing else.
fn read_xml(b: &mut Bytes<'_>) -> Option<String> {
    let length = b.len32()?;
    let text = std::str::from_utf8(b.take(length)?).ok()?;
    let doc = Document::parse(text.trim_end_matches('\0')).ok()?;
    let mut is_plain = true;
    doc.root.walk(&mut |e| {
        is_plain &= e.name.starts_with("a:") || std::ptr::eq(e, &doc.root);
        is_plain &= e.attrs().all(|(name, _)| !name.starts_with("r:"));
    });
    let mut out = String::new();
    for part in doc.root.elements() {
        part.write(&mut out);
    }
    is_plain.then_some(out)
}

/// The look in XML for one part of the element.
pub fn shape_xml(node: &Node<'_>, part: u16) -> Option<String> {
    node.all(kind::SHAPE_XML).find_map(|n| {
        let joined = n.record.joined();
        let mut b = Bytes(joined.get(12..)?);
        if b.u16()? != part {
            return None;
        }
        b.skip(6)?;
        read_xml(&mut b).map(|xml| format!("<c:spPr>{xml}</c:spPr>"))
    })
}

impl<'a> Writer<'_, 'a> {
    fn palette(&self, index: usize) -> [u8; 3] {
        self.globals.colors.get(index).copied().unwrap_or_default()
    }

    /// The line of a part, or None when it says nothing.
    pub fn line(&self, node: Option<&Node<'a>>, usual: Usual) -> Option<String> {
        let read = |node: &Node<'a>| {
            let mut b = node.bytes();
            Some((read_rgb(&mut b)?, b.u16()?, b.i16()?, b.u16()?))
        };
        let own = node.and_then(read);
        let Some((color, dash, weight, _)) = own.filter(|own| own.3 & 1 == 0) else {
            let color = match usual {
                Usual::Line(_) => self.palette(series_color(usual)),
                Usual::Text => return None,
                Usual::Plot => [0x80; 3],
                Usual::Filled(_) | Usual::Chart => [0; 3],
            };
            return Some(format!(r#"<a:ln w="12700">{}</a:ln>"#, solid(color)));
        };
        if dash == 5 {
            return Some("<a:ln><a:noFill/></a:ln>".into());
        }
        let width = match weight {
            -1 => 3_175,
            1 => 25_400,
            2 => 38_100,
            _ => 12_700,
        };
        let (dash, share) = match dash {
            1 => ("lgDash", 100),
            2 => ("sysDash", 100),
            3 => ("lgDashDot", 100),
            4 => ("lgDashDotDot", 100),
            6 => ("solid", 75),
            7 => ("solid", 50),
            8 => ("solid", 25),
            _ => ("solid", 100),
        };
        let mut fill = solid(color);
        if share < 100 {
            fill = fill.replace(
                "\"/>",
                &format!(r#""><a:alpha val="{share}000"/></a:srgbClr>"#),
            );
        }
        Some(format!(
            r#"<a:ln w="{width}">{fill}<a:prstDash val="{dash}"/></a:ln>"#
        ))
    }

    /// The fill of a part.
    fn fill(
        &self,
        area: Option<&Node<'a>>,
        more: Option<&Node<'a>>,
        usual: Usual,
    ) -> Option<String> {
        if let Some(xml) = more.and_then(|m| self.rich_fill(m)) {
            return Some(xml);
        }
        let read = |node: &Node<'a>| {
            let mut b = node.bytes();
            Some((read_rgb(&mut b)?, read_rgb(&mut b)?, b.u16()?, b.u16()?))
        };
        let own = area.and_then(read);
        let Some((front, back, pattern, _)) = own.filter(|own| own.3 & 1 == 0) else {
            return match usual {
                Usual::Text => None,
                Usual::Plot => Some(solid([0xC0; 3])),
                Usual::Chart => Some(solid([0xFF; 3])),
                Usual::Line(_) | Usual::Filled(_) => Some(solid(self.palette(series_color(usual)))),
            };
        };
        Some(match pattern {
            0 => "<a:noFill/>".into(),
            1 => solid(front),
            _ => {
                let name = PATTERNS.get(usize::from(pattern) - 2).unwrap_or(&"pct50");
                let color = |c: [u8; 3]| {
                    let [r, g, b] = c;
                    format!(r#"<a:srgbClr val="{r:02X}{g:02X}{b:02X}"/>"#)
                };
                format!(
                    r#"<a:pattFill prst="{name}"><a:fgClr>{}</a:fgClr><a:bgClr>{}</a:bgClr></a:pattFill>"#,
                    color(front),
                    color(back)
                )
            }
        })
    }

    /// A gradient, texture, or picture.
    fn rich_fill(&self, node: &Node<'a>) -> Option<String> {
        let joined = node.record.joined();
        let mut props = Props::default();
        for table in records(&joined) {
            props.read(table);
        }
        let look = Look {
            layers: vec![&props],
            palette: &self.globals.colors,
        };
        match look::fill(&Own(&self.lost_picture), "", &look, 1) {
            Fill::Xml(xml) if !xml.is_empty() => Some(xml),
            _ => None,
        }
    }

    pub fn frame_look(&self, node: &Node<'a>, usual: Usual) -> String {
        if let Some(xml) = shape_xml(node, 0) {
            return xml;
        }
        self.frame_parts(&node.children, usual)
    }

    /// The look that some records say together.
    pub fn frame_parts(&self, nodes: &[Node<'a>], usual: Usual) -> String {
        let find = |kind: u16| nodes.iter().find(|n| n.record.kind == kind);
        let fill = self.fill(find(kind::AREA), find(kind::FILL), usual);
        let line = self.line(find(kind::LINE), usual);
        format!(
            "<c:spPr>{}{}</c:spPr>",
            fill.unwrap_or_default(),
            line.unwrap_or_default()
        )
    }

    /// The look of a series or a point. What it does not say is taken from `base`, the look of
    /// its group.
    pub fn series_look(
        &self,
        own: Option<&Node<'a>>,
        base: Option<&Node<'a>>,
        usual: Usual,
    ) -> String {
        if let Some(xml) = own.and_then(|n| shape_xml(n, 0)) {
            return xml;
        }
        let find = |kind: u16| {
            own.and_then(|n| n.child(kind))
                .or_else(|| base.and_then(|n| n.child(kind)))
        };
        let fill = match usual {
            Usual::Filled(_) => self.fill(find(kind::AREA), find(kind::FILL), usual),
            _ => None,
        };
        let line = self.line(find(kind::LINE), usual);
        format!(
            "<c:spPr>{}{}</c:spPr>",
            fill.unwrap_or_default(),
            line.unwrap_or_default()
        )
    }

    /// The marks at the points of a line.
    pub fn marker(&self, own: Option<&Node<'a>>, base: Option<&Node<'a>>, series: usize) -> String {
        const NAMES: [&str; 10] = [
            "none", "square", "diamond", "triangle", "x", "star", "dot", "dash", "circle", "plus",
        ];
        const USUAL: [usize; 9] = [2, 1, 3, 4, 5, 8, 9, 7, 6];
        let node = own
            .and_then(|n| n.child(kind::MARKER))
            .or_else(|| base.and_then(|n| n.child(kind::MARKER)));
        let read = |node: &Node<'a>| {
            let mut b = node.bytes();
            let colors = (read_rgb(&mut b)?, read_rgb(&mut b)?);
            let (shape, flags) = (b.u16()?, b.u16()?);
            b.skip(4)?;
            Some((colors, usize::from(shape), flags, b.u32().unwrap_or(100)))
        };
        let own_look = own.and_then(|n| shape_xml(n, 1));
        let color = self.palette(series_color(Usual::Line(series)));
        let usual = ((color, color), USUAL[series % USUAL.len()], 0, 100);
        let ((line, fill), shape, flags, size) = match node.and_then(read) {
            Some(own) if own.2 & 1 == 0 => own,
            Some(own) => (usual.0, usual.1, 0, own.3),
            None => usual,
        };
        if shape == 0 {
            return r#"<c:marker><c:symbol val="none"/></c:marker>"#.into();
        }
        let name = NAMES.get(shape).unwrap_or(&"square");
        let look = own_look.unwrap_or_else(|| {
            let fill = if flags & 0x10 == 0 {
                solid(fill)
            } else {
                "<a:noFill/>".into()
            };
            let line = if flags & 0x20 == 0 {
                solid(line)
            } else {
                "<a:noFill/>".into()
            };
            format!(r#"<c:spPr>{fill}<a:ln w="9525">{line}</a:ln></c:spPr>"#)
        });
        format!(
            r#"<c:marker><c:symbol val="{name}"/><c:size val="{}"/>{look}</c:marker>"#,
            (size / 20).clamp(2, 72)
        )
    }

    /// The look of text that has the same everywhere.
    pub fn text_look(
        &self,
        font: Option<u16>,
        rotation: Option<u16>,
        xml: Option<&Node<'a>>,
    ) -> String {
        let own = xml.and_then(|n| {
            let joined = n.record.joined();
            let mut b = Bytes(joined.get(12..)?);
            b.skip(4)?;
            read_xml(&mut b)
        });
        if let Some(own) = own {
            return format!("<c:txPr>{own}</c:txPr>");
        }
        let font = font.and_then(|f| self.globals.looks.fonts.get(font_index(f)));
        let look = font
            .map(|f| run_look("a:defRPr", f, &self.globals.colors))
            .unwrap_or_else(|| "<a:defRPr/>".into());
        format!(
            r#"<c:txPr><a:bodyPr{}/><a:lstStyle/><a:p><a:pPr>{look}</a:pPr><a:endParaRPr lang="en-US"/></a:p></c:txPr>"#,
            turn(rotation)
        )
    }

    /// Text that is written in the chart itself, with the look of each part.
    pub fn rich_text(&self, node: &Node<'a>, text: &str) -> String {
        let usual = node.child(kind::FONT).and_then(|f| f.u16(0)).or(self.font);
        let mut looks = vec![(0, usual)];
        if let Some(runs) = node.child(kind::RUNS) {
            let mut b = runs.bytes();
            let count = b.u16().unwrap_or(0);
            for _ in 0..count {
                let (Some(at), Some(font)) = (b.len16(), b.u16()) else {
                    break;
                };
                looks.push((at, Some(font).filter(|f| *f != 0).or(usual)));
            }
        }
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut out = format!("<a:bodyPr{}/><a:lstStyle/><a:p>", turn(node.u16(30)));
        for (i, (at, font)) in looks.iter().enumerate() {
            let to = looks
                .get(i + 1)
                .map_or(units.len(), |n| n.0)
                .min(units.len());
            let part = String::from_utf16_lossy(units.get(*at..to).unwrap_or_default());
            let font = font.and_then(|f| self.globals.looks.fonts.get(font_index(f)));
            let look = font
                .map(|f| run_look("a:rPr", f, &self.globals.colors))
                .unwrap_or_default();
            for (n, line) in part.split(['\n', '\r']).enumerate() {
                if n > 0 {
                    out.push_str("</a:p><a:p>");
                }
                if !line.is_empty() {
                    let _ = write!(out, "<a:r>{look}<a:t>{}</a:t></a:r>", escape(line));
                }
            }
        }
        out.push_str("</a:p>");
        out
    }

    /// The title that is linked to the chart or an axis.
    pub fn linked_text(&self, nodes: &[Node<'a>], link: u16) -> Option<String> {
        let node = nodes.iter().find(|n| {
            n.record.kind == kind::TEXT
                && n.child(kind::LINK).and_then(|l| l.u16(0)) == Some(link)
                && n.u16(24).is_some_and(|flags| flags & 0x40 == 0)
        })?;
        let text = self.own_text(node)?;
        let source = node.all(kind::SOURCE).find_map(|s| self.source(s));
        let mut out = String::from("<c:title><c:tx>");
        let formula = source.and_then(|s| s.formula);
        let _ = match &formula {
            Some(formula) => write!(out, "<c:strRef>{}</c:strRef>", text_cache(formula, &text)),
            None => write!(out, "<c:rich>{}</c:rich>", self.rich_text(node, &text)),
        };
        out.push_str(r#"</c:tx><c:layout/><c:overlay val="0"/>"#);
        if let Some(frame) = node.child(kind::FRAME) {
            out.push_str(&self.frame_look(frame, Usual::Text));
        }
        if formula.is_some() {
            let font = node.child(kind::FONT).and_then(|f| f.u16(0));
            out.push_str(&self.text_look(font, node.u16(30), node.child(kind::TEXT_XML)));
        }
        out.push_str("</c:title>");
        Some(out)
    }

    /// The text stored next to a name or in a label.
    pub fn own_text(&self, node: &Node<'a>) -> Option<String> {
        let own = node.child(kind::SERIES_TEXT)?;
        let mut b = own.bytes();
        b.skip(2)?;
        let count = b.u8()?;
        let text = self.globals.text.read(&mut b, count.into())?;
        (!text.is_empty()).then_some(text)
    }
}

pub fn text_cache(formula: &str, text: &str) -> String {
    format!(
        r#"<c:f>{}</c:f><c:strCache><c:ptCount val="1"/><c:pt idx="0"><c:v>{}</c:v></c:pt></c:strCache>"#,
        escape(formula),
        escape(text)
    )
}

fn turn(rotation: Option<u16>) -> String {
    let degrees = match rotation {
        Some(n @ 1..=90) => -i32::from(n),
        Some(n @ 91..=180) => i32::from(n) - 90,
        Some(255) => return r#" rot="0" vert="wordArtVert""#.into(),
        _ => return String::new(),
    };
    format!(r#" rot="{}" vert="horz""#, degrees * 60_000)
}
