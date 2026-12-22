//! Pictures, shapes, and text boxes.

use std::fmt::Write as _;

use super::super::xml::escape;

/// The largest drawing, in the format's own units: 22 inches.
const MAX_SIZE: i64 = 22 * 914_400;
const PICTURES: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";
const SHAPES: &str = "http://schemas.microsoft.com/office/word/2010/wordprocessingShape";
const GROUPS: &str = "http://schemas.microsoft.com/office/word/2010/wordprocessingGroup";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Position {
    /// English metric units, 914,400 to the inch.
    Offset(i64),
    /// `left`, `center`, `bottom`, and so on.
    Align(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    /// `page`, `margin`, `column`, `paragraph`, and so on.
    pub from: &'static str,
    pub position: Position,
}

/// Where a drawing goes that is not in the line of text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    pub horizontal: Place,
    pub vertical: Place,
    /// `None`, `Square`, `Tight`, `Through`, or `TopAndBottom`.
    pub wrap: &'static str,
    /// `bothSides`, `left`, `right`, or `largest`.
    pub side: &'static str,
    pub behind: bool,
    /// Space to the text: top, left, bottom, right.
    pub distance: [i64; 4],
    /// Drawings with a higher number are on top.
    pub order: u32,
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    pub preset: &'static str,
    pub fill: Option<[u8; 3]>,
    /// The outline and its width.
    pub line: Option<([u8; 3], i64)>,
    pub dash: Option<&'static str>,
    /// The paragraphs of a text box.
    pub text: Option<String>,
    /// Space around the text: top, left, bottom, right.
    pub insets: [i64; 4],
    /// `t`, `ctr`, or `b`.
    pub align: &'static str,
}

impl Default for Shape {
    fn default() -> Self {
        Self {
            preset: "rect",
            fill: None,
            line: None,
            dash: None,
            text: None,
            insets: [45_720, 91_440, 45_720, 91_440],
            align: "t",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    Picture {
        /// The place of the picture in the document's media.
        media: usize,
        /// Thousandths of a percent cut from the left, top, right, and bottom.
        crop: [i32; 4],
    },
    Shape(Shape),
    /// Drawings with their offset from the top left corner.
    Group(Vec<(i64, i64, Drawing)>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Drawing {
    pub width: i64,
    pub height: i64,
    pub content: Content,
    /// 60,000ths of a degree clockwise.
    pub rotation: i32,
    pub flip: (bool, bool),
    pub name: String,
    pub alt: String,
    pub anchor: Option<Anchor>,
}

fn size(value: i64) -> i64 {
    value.clamp(1, MAX_SIZE)
}

fn distance(value: i64) -> i64 {
    value.clamp(0, MAX_SIZE)
}

impl Drawing {
    pub fn new(width: i64, height: i64, content: Content) -> Self {
        Self {
            width,
            height,
            content,
            rotation: 0,
            flip: (false, false),
            name: String::new(),
            alt: String::new(),
            anchor: None,
        }
    }

    /// The pictures it shows.
    pub(super) fn media(&self, out: &mut Vec<usize>) {
        match &self.content {
            Content::Picture { media, .. } => out.push(*media),
            Content::Shape(_) => {}
            Content::Group(items) => items.iter().for_each(|i| i.2.media(out)),
        }
    }

    /// The element that goes in a run.
    pub(super) fn xml(&self, next_id: &mut u32) -> String {
        let (uri, needs) = match self.content {
            Content::Picture { .. } => (PICTURES, None),
            Content::Shape(_) => (SHAPES, Some("wps")),
            Content::Group(_) => (GROUPS, Some("wpg")),
        };
        let mut out = String::new();
        if let Some(needs) = needs {
            let _ = write!(
                out,
                r#"<mc:AlternateContent><mc:Choice Requires="{needs}">"#
            );
        }
        out.push_str("<w:drawing>");
        let (width, height) = (size(self.width), size(self.height));
        let extent = format!(r#"<wp:extent cx="{width}" cy="{height}"/>"#);
        *next_id += 1;
        let name = match (self.name.is_empty(), needs) {
            (false, _) => escape(&self.name),
            (true, None) => format!("Picture {next_id}"),
            (true, Some(_)) => format!("Shape {next_id}"),
        };
        let about = format!(
            r#"<wp:docPr id="{next_id}" name="{name}" descr="{}"/>"#,
            escape(&self.alt)
        );
        let end = match &self.anchor {
            None => {
                let _ = write!(
                    out,
                    r#"<wp:inline distT="0" distB="0" distL="0" distR="0">{extent}{about}"#
                );
                "</wp:inline>"
            }
            Some(anchor) => {
                anchor.open(&extent, &about, &mut out);
                "</wp:anchor>"
            }
        };
        let _ = write!(out, r#"<a:graphic><a:graphicData uri="{uri}">"#);
        self.graphic(0, 0, next_id, &mut out, true);
        let _ = write!(out, "</a:graphicData></a:graphic>{end}</w:drawing>");
        if needs.is_some() {
            out.push_str("</mc:Choice></mc:AlternateContent>");
        }
        out
    }

    fn transform(&self, x: i64, y: i64, more: &str) -> String {
        let mut out = String::from("<a:xfrm");
        if self.rotation != 0 {
            let _ = write!(out, r#" rot="{}""#, self.rotation.rem_euclid(21_600_000));
        }
        for (name, on) in [("flipH", self.flip.0), ("flipV", self.flip.1)] {
            if on {
                let _ = write!(out, r#" {name}="1""#);
            }
        }
        let _ = write!(
            out,
            r#"><a:off x="{x}" y="{y}"/><a:ext cx="{}" cy="{}"/>{more}</a:xfrm>"#,
            size(self.width),
            size(self.height)
        );
        out
    }

    fn graphic(&self, x: i64, y: i64, next_id: &mut u32, out: &mut String, outer: bool) {
        let (x, y) = (x.clamp(-MAX_SIZE, MAX_SIZE), y.clamp(-MAX_SIZE, MAX_SIZE));
        match &self.content {
            Content::Picture { media, crop } => {
                *next_id += 1;
                let _ = write!(
                    out,
                    r#"<pic:pic><pic:nvPicPr><pic:cNvPr id="{next_id}" name="{}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="rIdM{media}"/>"#,
                    escape(&self.name)
                );
                if *crop != [0; 4] {
                    let [l, t, r, b] = crop.map(|c| c.clamp(-1_000_000, 99_000));
                    let _ = write!(out, r#"<a:srcRect l="{l}" t="{t}" r="{r}" b="{b}"/>"#);
                }
                let _ = write!(
                    out,
                    r#"<a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr>{}<a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic>"#,
                    self.transform(x, y, "")
                );
            }
            Content::Shape(shape) => {
                out.push_str("<wps:wsp>");
                if !outer {
                    *next_id += 1;
                    let _ = write!(
                        out,
                        r#"<wps:cNvPr id="{next_id}" name="{}"/>"#,
                        escape(&self.name)
                    );
                }
                let kind = if shape.text.is_some() {
                    r#"<wps:cNvSpPr txBox="1"/>"#
                } else {
                    "<wps:cNvSpPr/>"
                };
                let _ = write!(
                    out,
                    r#"{kind}<wps:spPr>{}<a:prstGeom prst="{}"><a:avLst/></a:prstGeom>"#,
                    self.transform(x, y, ""),
                    shape.preset
                );
                let solid = |[r, g, b]: [u8; 3]| {
                    format!(
                        r#"<a:solidFill><a:srgbClr val="{r:02X}{g:02X}{b:02X}"/></a:solidFill>"#
                    )
                };
                out.push_str(&shape.fill.map_or_else(|| "<a:noFill/>".into(), solid));
                match shape.line {
                    Some((color, width)) => {
                        let _ = write!(
                            out,
                            r#"<a:ln w="{}">{}"#,
                            width.clamp(1, 20_116_800),
                            solid(color)
                        );
                        if let Some(dash) = shape.dash {
                            let _ = write!(out, r#"<a:prstDash val="{dash}"/>"#);
                        }
                        out.push_str("</a:ln>");
                    }
                    None => out.push_str("<a:ln><a:noFill/></a:ln>"),
                }
                out.push_str("</wps:spPr>");
                if let Some(text) = &shape.text {
                    let _ = write!(
                        out,
                        "<wps:txbx><w:txbxContent>{text}</w:txbxContent></wps:txbx>"
                    );
                }
                let [top, left, bottom, right] = shape.insets.map(distance);
                let _ = write!(
                    out,
                    r#"<wps:bodyPr lIns="{left}" tIns="{top}" rIns="{right}" bIns="{bottom}" anchor="{}"/></wps:wsp>"#,
                    shape.align
                );
            }
            Content::Group(items) => {
                let tag = if outer { "wgp" } else { "grpSp" };
                let _ = write!(out, "<wpg:{tag}>");
                if !outer {
                    *next_id += 1;
                    let _ = write!(
                        out,
                        r#"<wpg:cNvPr id="{next_id}" name="{}"/>"#,
                        escape(&self.name)
                    );
                }
                let inside = format!(
                    r#"<a:chOff x="0" y="0"/><a:chExt cx="{}" cy="{}"/>"#,
                    size(self.width),
                    size(self.height)
                );
                let _ = write!(
                    out,
                    "<wpg:cNvGrpSpPr/><wpg:grpSpPr>{}</wpg:grpSpPr>",
                    self.transform(x, y, &inside)
                );
                for (x, y, item) in items {
                    item.graphic(*x, *y, next_id, out, false);
                }
                let _ = write!(out, "</wpg:{tag}>");
            }
        }
    }
}

impl Anchor {
    fn open(&self, extent: &str, about: &str, out: &mut String) {
        let [top, left, bottom, right] = self.distance.map(distance);
        let _ = write!(
            out,
            r#"<wp:anchor distT="{top}" distB="{bottom}" distL="{left}" distR="{right}" simplePos="0" relativeHeight="{}" behindDoc="{}" locked="{}" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/>"#,
            self.order,
            u8::from(self.behind),
            u8::from(self.locked)
        );
        for (tag, place) in [("positionH", self.horizontal), ("positionV", self.vertical)] {
            let _ = write!(out, r#"<wp:{tag} relativeFrom="{}">"#, place.from);
            let _ = match place.position {
                Position::Offset(by) => write!(
                    out,
                    "<wp:posOffset>{}</wp:posOffset>",
                    by.clamp(-MAX_SIZE, MAX_SIZE)
                ),
                Position::Align(to) => write!(out, "<wp:align>{to}</wp:align>"),
            };
            let _ = write!(out, "</wp:{tag}>");
        }
        out.push_str(extent);
        let _ = match self.wrap {
            "None" | "TopAndBottom" => write!(out, "<wp:wrap{}/>", self.wrap),
            "Square" => write!(out, r#"<wp:wrapSquare wrapText="{}"/>"#, self.side),
            // The outline to wrap to is the drawing's own rectangle.
            tight => write!(
                out,
                r#"<wp:wrap{tight} wrapText="{}"><wp:wrapPolygon edited="0"><wp:start x="0" y="0"/><wp:lineTo x="0" y="21600"/><wp:lineTo x="21600" y="21600"/><wp:lineTo x="21600" y="0"/><wp:lineTo x="0" y="0"/></wp:wrapPolygon></wp:wrap{tight}>"#,
                self.side
            ),
        };
        out.push_str(about);
    }
}
