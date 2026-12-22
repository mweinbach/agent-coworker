//! Pictures, shapes, text boxes, and charts that lie over the cells.

use std::collections::HashMap;
use std::fmt::Write as _;

use super::Reader;
use super::chart;
use super::looks::font_of;
use super::sheet::Table;
use super::styles::{Props, Styles};
use super::text::Text;
use super::values::points;
use crate::docs::odt::{crop, preset_of, transform};
use crate::sheets::older::book::{CHART_TYPE, Links};
use crate::sheets::older::corners::POINT;
use crate::sheets::older::runs::run_look;
use crate::sheets::xml::{Document, Element, escape};

/// Shapes that one workbook may have.
const MAX_SHAPES: usize = 50_000;
const MAX_DEPTH: usize = 16;
/// Paragraphs in one shape.
const MAX_PARAGRAPHS: usize = 5_000;
const INCH: f64 = 72.0 * POINT;
const NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/chart";

/// The pictures that are in the new workbook already, by their place in the file.
#[derive(Default)]
pub struct Media {
    known: HashMap<String, Option<String>>,
    pub shapes: usize,
}

/// Where a shape is, in English Metric Units, and how it is turned.
#[derive(Debug, Clone, Copy, Default)]
struct Frame {
    left: f64,
    top: f64,
    width: f64,
    height: f64,
    /// Degrees clockwise.
    turn: f64,
    flips: (bool, bool),
}

fn length(e: &Element, name: &str) -> Option<f64> {
    Some(points(&e.attr(name)?)? * POINT)
}

impl Frame {
    /// `origin` is the corner that the shape counts from.
    fn read(e: &Element, origin: (f64, f64)) -> Self {
        let get = |name: &str| length(e, name).unwrap_or(0.0);
        let mut out = Self {
            left: get("svg:x"),
            top: get("svg:y"),
            width: get("svg:width").max(0.0),
            height: get("svg:height").max(0.0),
            ..Self::default()
        };
        if matches!(e.local(), "line" | "connector" | "measure") {
            let [x1, y1, x2, y2] = ["svg:x1", "svg:y1", "svg:x2", "svg:y2"].map(get);
            out = Self {
                left: x1.min(x2),
                top: y1.min(y2),
                width: (x2 - x1).abs(),
                height: (y2 - y1).abs(),
                turn: 0.0,
                flips: (x2 < x1, y2 < y1),
            };
        }
        if let Some(raw) = e.attr("draw:transform") {
            // The turn is around the upper left corner here, and around the middle in Excel.
            let (angle, to) = transform(&raw);
            let (x, y) = (out.width / 2.0, out.height / 2.0);
            let (sin, cos) = angle.sin_cos();
            out.left = to.0 as f64 + x * cos + y * sin - x;
            out.top = to.1 as f64 + y * cos - x * sin - y;
            out.turn = (-angle.to_degrees()).rem_euclid(360.0);
        }
        out.left += origin.0;
        out.top += origin.1;
        out
    }

    fn placed(&self) -> String {
        let mut turned = String::new();
        let turn = (self.turn * 60_000.0).round() as i64;
        if turn != 0 {
            let _ = write!(turned, r#" rot="{turn}""#);
        }
        if self.flips.0 {
            turned.push_str(r#" flipH="1""#);
        }
        if self.flips.1 {
            turned.push_str(r#" flipV="1""#);
        }
        format!(
            r#"<a:xfrm{turned}><a:off x="{:.0}" y="{:.0}"/><a:ext cx="{:.0}" cy="{:.0}"/>"#,
            self.left, self.top, self.width, self.height
        )
    }

    /// The area that the shape takes on the sheet. Excel keeps the one of a shape on its side as it
    /// was before it was turned by a quarter.
    fn area(&self) -> (f64, f64, f64, f64) {
        let is_on_side = matches!(self.turn, 45.0..135.0 | 225.0..315.0);
        let (left, top, width, height) = if is_on_side {
            (
                self.left + (self.width - self.height) / 2.0,
                self.top + (self.height - self.width) / 2.0,
                self.height,
                self.width,
            )
        } else {
            (self.left, self.top, self.width, self.height)
        };
        (left.max(0.0), top.max(0.0), left + width, top + height)
    }
}

fn solid([r, g, b]: [u8; 3], opacity: f64) -> String {
    let alpha = if opacity < 1.0 {
        format!(r#"<a:alpha val="{:.0}"/>"#, opacity.max(0.0) * 100_000.0)
    } else {
        String::new()
    };
    format!(
        r#"<a:solidFill><a:srgbClr val="{r:02X}{g:02X}{b:02X}">{alpha}</a:srgbClr></a:solidFill>"#
    )
}

/// What fills a shape. Nothing when the file does not say.
pub fn fill(props: &Props, styles: &Styles) -> Option<String> {
    let opacity = props.share("draw:opacity").unwrap_or(1.0);
    let color = props.color("draw:fill-color");
    Some(match props.get("draw:fill")? {
        "none" => "<a:noFill/>".into(),
        "gradient" => {
            let own = props.get("draw:fill-gradient-name");
            let own = own.and_then(|n| styles.gradients.get(n));
            let Some(own) = own else {
                return color.map(|c| solid(c, opacity));
            };
            let stop = |name: &str| own.attr(name).and_then(|c| crate::sheets::styles::hex(&c));
            let (start, end) = (stop("draw:start-color")?, stop("draw:end-color")?);
            let angle = own.attr("draw:angle").unwrap_or_default();
            // Older files count in tenths of a degree.
            let angle = match angle.strip_suffix("deg") {
                Some(degrees) => degrees.parse::<f64>().unwrap_or(0.0),
                None => angle.parse::<f64>().unwrap_or(0.0) / 10.0,
            };
            let rgb = |[r, g, b]: [u8; 3]| format!(r#"<a:srgbClr val="{r:02X}{g:02X}{b:02X}"/>"#);
            let is_round = !matches!(
                own.attr("draw:style").as_deref(),
                Some("linear" | "axial") | None
            );
            let (first, last, way) = if is_round {
                let path = r#"<a:path path="circle"><a:fillToRect l="50000" t="50000" r="50000" b="50000"/></a:path>"#;
                (end, start, path.to_owned())
            } else {
                let turn = (90.0 - angle).rem_euclid(360.0) * 60_000.0;
                (
                    start,
                    end,
                    format!(r#"<a:lin ang="{turn:.0}" scaled="0"/>"#),
                )
            };
            format!(
                r#"<a:gradFill rotWithShape="1"><a:gsLst><a:gs pos="0">{}</a:gs><a:gs pos="100000">{}</a:gs></a:gsLst>{way}</a:gradFill>"#,
                rgb(first),
                rgb(last)
            )
        }
        _ => solid(color?, opacity),
    })
}

/// The line around a shape. `usual` says whether there is one when the file does not say.
pub fn line(props: &Props, usual: bool) -> String {
    let stroke = props
        .get("draw:stroke")
        .unwrap_or(if usual { "solid" } else { "none" });
    if stroke == "none" {
        return "<a:ln><a:noFill/></a:ln>".into();
    }
    let width = props.points("svg:stroke-width").unwrap_or(0.0) * POINT;
    let color = props.color("svg:stroke-color").unwrap_or_default();
    let opacity = props.share("svg:stroke-opacity").unwrap_or(1.0);
    let mut out = format!(
        r#"<a:ln w="{:.0}">{}"#,
        width.clamp(6_350.0, 20_116_800.0),
        solid(color, opacity)
    );
    if stroke == "dash" {
        out.push_str(r#"<a:prstDash val="dash"/>"#);
    }
    for (name, tag) in [
        ("draw:marker-start", "headEnd"),
        ("draw:marker-end", "tailEnd"),
    ] {
        if props.get(name).is_some_and(|m| !m.is_empty()) {
            let _ = write!(out, r#"<a:{tag} type="triangle"/>"#);
        }
    }
    out.push_str("</a:ln>");
    out
}

/// What the parts of one drawing share while it is written.
struct Canvas {
    links: Links,
    count: usize,
}

impl Canvas {
    fn name(&mut self, e: &Element, usual: &str) -> String {
        self.count += 1;
        let number = self.count + 1;
        let name = e.attr("draw:name").filter(|n| !n.is_empty());
        let name = name.unwrap_or_else(|| format!("{usual} {}", self.count));
        let mut out = format!(r#"<xdr:cNvPr id="{number}" name="{}""#, escape(&name));
        for (tag, attribute) in [("desc", "descr"), ("title", "title")] {
            let text = e
                .elements()
                .find(|c| c.name == format!("svg:{tag}"))
                .map(Element::text);
            if let Some(text) = text.filter(|t| !t.is_empty()) {
                let _ = write!(
                    out,
                    r#" {attribute}="{}""#,
                    escape(&text).replace('\n', "&#10;")
                );
            }
        }
        out.push_str("/>");
        out
    }
}

impl Reader<'_, '_> {
    /// Keeps a shape for later, when the sizes of all rows are known.
    pub fn keep_shape(&mut self, e: &Element, cell: Option<(u32, u32)>, table: &mut Table) {
        if self.media.shapes >= MAX_SHAPES {
            self.book
                .note(format!("Only the first {MAX_SHAPES} shapes are kept."));
            return;
        }
        self.media.shapes += 1;
        table.shapes.push((e.clone(), cell));
    }

    pub fn write_shapes(&mut self, table: &mut Table) -> Result<(), String> {
        let mut canvas = Canvas {
            links: Links::default(),
            count: 0,
        };
        let mut out = String::new();
        for (e, cell) in std::mem::take(&mut table.shapes) {
            let origin = cell.map_or((0.0, 0.0), |(row, col)| table.grid.origin(row, col));
            let mut inner = String::new();
            let Some(frame) = self.shape(&e, origin, &mut canvas, 0, &mut inner)? else {
                continue;
            };
            let (left, top, right, bottom) = frame.area();
            let moves = match cell {
                None => "absolute",
                Some(_) if e.attr("table:end-cell-address").is_some() => "twoCell",
                Some(_) => "oneCell",
            };
            let _ = write!(
                out,
                r#"<xdr:twoCellAnchor editAs="{moves}">{}{}{inner}<xdr:clientData/></xdr:twoCellAnchor>"#,
                table.grid.corner(left, top).to_xml("from"),
                table.grid.corner(right, bottom).to_xml("to"),
            );
        }
        if !out.is_empty() {
            self.book
                .add_shapes(&mut table.sheet, &out, &canvas.links)?;
        }
        let notes = std::mem::take(&mut table.notes)
            .into_iter()
            .map(|(mut note, size)| {
                // The box is next to the cell and as large as the file says.
                note.place = size.map(|(width, height)| {
                    let (x, y) = table.grid.origin(note.row, note.col + 1);
                    let (x, y) = (x + 12.0 * POINT, (y - 8.0 * POINT).max(0.0));
                    let from = table.grid.corner(x, y).pixels();
                    let to = table
                        .grid
                        .corner(x + width * POINT, y + height * POINT)
                        .pixels();
                    let ([a, b, c, d], [e, f, g, h]) = (from, to);
                    [a, b, c, d, e, f, g, h]
                });
                note
            });
        let notes = notes.collect();
        self.book.add_notes(&mut table.sheet, notes, true);
        Ok(())
    }

    /// Writes a shape and what is in it. None when nothing of it is kept.
    fn shape(
        &mut self,
        e: &Element,
        origin: (f64, f64),
        canvas: &mut Canvas,
        depth: usize,
        out: &mut String,
    ) -> Result<Option<Frame>, String> {
        if depth > MAX_DEPTH {
            return Ok(None);
        }
        let mut frame = Frame::read(e, origin);
        match e.local() {
            // A shape that is a link.
            "a" => {
                return match e.elements().next() {
                    Some(inner) => self.shape(inner, origin, canvas, depth + 1, out),
                    None => Ok(None),
                };
            }
            "g" => return self.group(e, origin, canvas, depth, out),
            "control" => {
                self.book
                    .note("Form controls, such as buttons and lists, are left out.");
                return Ok(None);
            }
            "frame" if e.child("text-box").is_none() => {
                return self.framed(e, frame, canvas, out);
            }
            "glue-point" | "page-thumbnail" | "layer-set" => return Ok(None),
            _ => {}
        }
        let props = self.graphic(e);
        let inside = e.child("text-box").unwrap_or(e);
        let is_frame = e.local() == "frame";
        if frame.width == 0.0 && is_frame {
            frame.width = length(e, "fo:min-width").unwrap_or(2.0 * INCH);
        }
        if frame.height == 0.0 && is_frame {
            frame.height = length(inside, "fo:min-height").unwrap_or(INCH / 2.0);
        }
        let is_line = matches!(e.local(), "line" | "connector" | "measure");
        let geometry = match e.local() {
            "path" | "polygon" | "polyline" => outline(e),
            "ellipse" | "circle" => preset("ellipse"),
            "rect" if e.attr("draw:corner-radius").is_some() => preset("roundRect"),
            _ if is_line => preset("line"),
            "custom-shape" => {
                let own = e.child("enhanced-geometry");
                if let Some(own) = own {
                    frame.flips.0 ^= own.flag("draw:mirror-horizontal", false);
                    frame.flips.1 ^= own.flag("draw:mirror-vertical", false);
                }
                let kind = own.and_then(|g| g.attr("draw:type")).unwrap_or_default();
                let name = preset_of(&kind);
                if name == "rect"
                    && !matches!(
                        kind.as_str(),
                        "rectangle" | "" | "ooxml-rect" | "mso-spt202" | "mso-spt1"
                    )
                {
                    self.book
                        .note("Some shapes with an outline of their own are rectangles now.");
                }
                preset(name)
            }
            _ => preset("rect"),
        };
        let surface = if is_line || e.local() == "polyline" {
            String::new()
        } else {
            fill(&props, &self.styles).unwrap_or_else(|| "<a:noFill/>".into())
        };
        let text = self.body(inside, &props);
        let _ = write!(
            out,
            r#"<xdr:sp macro="" textlink=""><xdr:nvSpPr>{}<xdr:cNvSpPr{}/></xdr:nvSpPr><xdr:spPr>{}</a:xfrm>{geometry}{surface}{}</xdr:spPr>{text}</xdr:sp>"#,
            canvas.name(e, if is_frame { "TextBox" } else { "Shape" }),
            if is_frame { r#" txBox="1""# } else { "" },
            frame.placed(),
            line(&props, !is_frame),
        );
        Ok(Some(frame))
    }

    fn graphic(&self, e: &Element) -> Props {
        let name = e
            .attr("draw:style-name")
            .or_else(|| e.attr("presentation:style-name"))
            .unwrap_or_default();
        self.styles.props("graphic", &name)
    }

    fn group(
        &mut self,
        e: &Element,
        origin: (f64, f64),
        canvas: &mut Canvas,
        depth: usize,
        out: &mut String,
    ) -> Result<Option<Frame>, String> {
        let name = canvas.name(e, "Group");
        let mut inner = String::new();
        let mut area: Option<(f64, f64, f64, f64)> = None;
        for part in e
            .elements()
            .filter(|p| p.prefix() == "draw:" || p.prefix() == "dr3d:")
        {
            let Some(own) = self.shape(part, origin, canvas, depth + 1, &mut inner)? else {
                continue;
            };
            let own = own.area();
            area = Some(area.map_or(own, |a| {
                (
                    a.0.min(own.0),
                    a.1.min(own.1),
                    a.2.max(own.2),
                    a.3.max(own.3),
                )
            }));
        }
        let Some((left, top, right, bottom)) = area else {
            return Ok(None);
        };
        let frame = Frame {
            left,
            top,
            width: right - left,
            height: bottom - top,
            ..Frame::default()
        };
        let _ = write!(
            out,
            r#"<xdr:grpSp><xdr:nvGrpSpPr>{name}<xdr:cNvGrpSpPr/></xdr:nvGrpSpPr><xdr:grpSpPr>{}<a:chOff x="{left:.0}" y="{top:.0}"/><a:chExt cx="{:.0}" cy="{:.0}"/></a:xfrm></xdr:grpSpPr>{inner}</xdr:grpSp>"#,
            frame.placed(),
            frame.width,
            frame.height
        );
        Ok(Some(frame))
    }

    /// A frame with a chart, a picture, or something of another program in it.
    fn framed(
        &mut self,
        e: &Element,
        frame: Frame,
        canvas: &mut Canvas,
        out: &mut String,
    ) -> Result<Option<Frame>, String> {
        if let Some(object) = e.child("object").or_else(|| e.child("object-ole")) {
            if let Some(chart) = self.chart(object)? {
                let part = self.book.part_name("xl/charts/chart", "xml");
                self.book.add_part(&part, CHART_TYPE, chart);
                let link = canvas.links.add("chart", &part);
                let _ = write!(
                    out,
                    r#"<xdr:graphicFrame macro=""><xdr:nvGraphicFramePr>{}<xdr:cNvGraphicFramePr/></xdr:nvGraphicFramePr><xdr:xfrm><a:off x="{:.0}" y="{:.0}"/><a:ext cx="{:.0}" cy="{:.0}"/></xdr:xfrm><a:graphic><a:graphicData uri="{NS}"><c:chart xmlns:c="{NS}" r:id="{link}"/></a:graphicData></a:graphic></xdr:graphicFrame>"#,
                    canvas.name(e, "Chart"),
                    frame.left,
                    frame.top,
                    frame.width,
                    frame.height,
                );
                return Ok(Some(frame));
            }
            self.book
                .note("Things from other programs are pictures now, and cannot be opened.");
        } else if e.child("plugin").is_some() {
            self.book.note("Sounds and videos are pictures now.");
        }
        let mut picture = None;
        for image in e.all("image").take(4) {
            let Some(address) = image.attr("xlink:href") else {
                continue;
            };
            if let Some(part) = self.picture(&address)? {
                picture = Some(part);
                break;
            }
        }
        let Some(part) = picture else {
            self.book.note(
                "Some pictures are left out because they are not in the file or cannot be read.",
            );
            return Ok(None);
        };
        let link = canvas.links.add("image", &part);
        let props = self.graphic(e);
        let size = [frame.width as i64, frame.height as i64];
        let [left, top, right, bottom] = crop(props.get("fo:clip"), size);
        let cut = if [left, top, right, bottom] == [0; 4] {
            String::new()
        } else {
            format!(r#"<a:srcRect l="{left}" t="{top}" r="{right}" b="{bottom}"/>"#)
        };
        let opacity = props.share("draw:image-opacity").filter(|o| *o < 1.0);
        let faded =
            opacity.map(|o| format!(r#"<a:alphaModFix amt="{:.0}"/>"#, o.max(0.0) * 100_000.0));
        let _ = write!(
            out,
            r#"<xdr:pic><xdr:nvPicPr>{}<xdr:cNvPicPr><a:picLocks noChangeAspect="1"/></xdr:cNvPicPr></xdr:nvPicPr><xdr:blipFill><a:blip r:embed="{link}">{}</a:blip>{cut}<a:stretch><a:fillRect/></a:stretch></xdr:blipFill><xdr:spPr>{}</a:xfrm>{}{}</xdr:spPr></xdr:pic>"#,
            canvas.name(e, "Picture"),
            faded.unwrap_or_default(),
            frame.placed(),
            preset("rect"),
            line(&props, false),
        );
        Ok(Some(frame))
    }

    /// The part of the new workbook with a picture of the file. Pictures from elsewhere are never
    /// fetched.
    fn picture(&mut self, address: &str) -> Result<Option<String>, String> {
        let address = address.trim_start_matches("./");
        if let Some(known) = self.media.known.get(address) {
            return Ok(known.clone());
        }
        let bytes = self.package.bytes(address)?.filter(|b| !b.is_empty());
        let part = bytes.and_then(|bytes| {
            let kind = crate::zip_guard::detect_media_mime(&bytes, address);
            let extension = match kind.as_str() {
                "image/png" => "png",
                "image/jpeg" => "jpeg",
                "image/gif" => "gif",
                "image/bmp" => "bmp",
                "image/tiff" => "tiff",
                "image/x-emf" | "image/emf" => "emf",
                "image/x-wmf" | "image/wmf" => "wmf",
                _ => return None,
            };
            let part = self.book.part_name("xl/media/image", extension);
            self.book.add_part(&part, &kind, bytes);
            Some(part)
        });
        self.media.known.insert(address.to_owned(), part.clone());
        Ok(part)
    }

    /// The chart in an object, or none when it is something else.
    fn chart(&mut self, object: &Element) -> Result<Option<String>, String> {
        let Some(folder) = object.attr("xlink:href") else {
            return Ok(None);
        };
        let folder = folder
            .trim_start_matches("./")
            .trim_end_matches('/')
            .to_owned();
        let Some(content) = self.package.document(&format!("{folder}/content.xml"))? else {
            return Ok(None);
        };
        let Some(own) = content.root.path(&["body", "chart", "chart"]) else {
            return Ok(None);
        };
        let mut styles = Styles::default();
        let common: Option<Document> = self.package.document(&format!("{folder}/styles.xml"))?;
        if let Some(common) = common {
            styles.add(&common.root);
        }
        styles.add(&content.root);
        chart::build(own, &styles, &mut self.formulas, self.book)
    }

    /// The texts of a shape, or nothing when it has none.
    fn body(&self, e: &Element, props: &Props) -> String {
        let mut paragraphs = Vec::new();
        collect(e, 0, &mut paragraphs);
        if paragraphs.is_empty() {
            return String::new();
        }
        let anchor = match props.get("draw:textarea-vertical-align") {
            Some("middle") => "ctr",
            Some("bottom") => "b",
            _ => "t",
        };
        let inset = |side: &str, usual: f64| {
            props.points(&format!("fo:padding-{side}")).unwrap_or(usual) * POINT
        };
        let wrap = if props.is("fo:wrap-option", "no-wrap") {
            "none"
        } else {
            "square"
        };
        let mut out = format!(
            r#"<xdr:txBody><a:bodyPr vertOverflow="clip" wrap="{wrap}" lIns="{:.0}" tIns="{:.0}" rIns="{:.0}" bIns="{:.0}" anchor="{anchor}"/><a:lstStyle/>"#,
            inset("left", 7.2),
            inset("top", 3.6),
            inset("right", 7.2),
            inset("bottom", 3.6)
        );
        let usual = match props.get("draw:textarea-horizontal-align") {
            Some("center") => "ctr",
            Some("right") => "r",
            _ => "l",
        };
        for (paragraph, level) in paragraphs {
            let own = paragraph.attr("text:style-name").unwrap_or_default();
            let own = props.with(&self.styles.props("paragraph", &own));
            let align = match own.get("fo:text-align") {
                Some("center") => "ctr",
                Some("end" | "right") => "r",
                Some("justify") => "just",
                Some("start" | "left") => "l",
                _ => usual,
            };
            let _ = write!(out, r#"<a:p><a:pPr algn="{align}""#);
            if level > 0 {
                let margin = 228_600 * level.min(9);
                let _ = write!(
                    out,
                    r#" marL="{margin}" indent="-228600"><a:buChar char="•"/></a:pPr>"#
                );
            } else {
                out.push_str("/>");
            }
            for part in Text::of_paragraph(paragraph).parts {
                let look = match &part.style {
                    Some(style) => own.with(&self.styles.props("text", style)),
                    None => own.clone(),
                };
                let look = run_look("a:rPr", &font_of(&look, &self.styles), &[]);
                for (i, line) in part.text.split('\n').enumerate() {
                    if i > 0 {
                        out.push_str("<a:br/>");
                    }
                    if !line.is_empty() {
                        let _ = write!(out, "<a:r>{look}<a:t>{}</a:t></a:r>", escape(line));
                    }
                }
            }
            out.push_str("</a:p>");
        }
        out.push_str("</xdr:txBody>");
        out
    }
}

/// The paragraphs in a shape, with how deep each is in lists.
fn collect<'e>(e: &'e Element, level: usize, out: &mut Vec<(&'e Element, usize)>) {
    if level > MAX_DEPTH {
        return;
    }
    for child in e.elements() {
        if out.len() >= MAX_PARAGRAPHS {
            return;
        }
        match child.name.as_str() {
            "text:p" | "text:h" => out.push((child, level)),
            "text:list" => {
                for item in child.elements() {
                    collect(item, level + 1, out);
                }
            }
            _ => {}
        }
    }
}

fn preset(name: &str) -> String {
    format!(r#"<a:prstGeom prst="{name}"><a:avLst/></a:prstGeom>"#)
}

/// The outline of a drawn line or area, or a rectangle when it is not understood.
fn outline(e: &Element) -> String {
    let view = e.attr("svg:viewBox").unwrap_or_default();
    let view: Vec<f64> = view
        .split([' ', ','])
        .filter_map(|n| n.parse().ok())
        .filter(|n: &f64| n.abs() < 1e9)
        .collect();
    let [left, top, width, height] = view[..] else {
        return preset("rect");
    };
    let raw = e.attr("svg:d").or_else(|| {
        let points = e.attr("draw:points")?;
        let end = if e.local() == "polygon" { "Z" } else { "" };
        Some(format!("M{points}{end}"))
    });
    let inner = raw.and_then(|d| path_steps(&d, (left, top)));
    let Some(inner) = inner.filter(|_| width > 0.0 || height > 0.0) else {
        return preset("rect");
    };
    format!(
        r#"<a:custGeom><a:avLst/><a:gdLst/><a:ahLst/><a:cxnLst/><a:rect l="0" t="0" r="r" b="b"/><a:pathLst><a:path w="{:.0}" h="{:.0}">{inner}</a:path></a:pathLst></a:custGeom>"#,
        width.max(1.0),
        height.max(1.0)
    )
}

/// Points that one outline may have.
const MAX_POINTS: usize = 20_000;

/// The steps of a path, in the words of a drawing in a workbook.
fn path_steps(raw: &str, origin: (f64, f64)) -> Option<String> {
    let mut out = String::new();
    let mut numbers = Vec::new();
    let mut step = None;
    let mut at = (0.0, 0.0);
    let mut start = (0.0, 0.0);
    let mut count = 0;
    let mut rest = raw;
    loop {
        rest = rest.trim_start_matches([' ', ',', '\n', '\t', '\r']);
        let next = rest.chars().next();
        if next.is_none_or(|c| c.is_ascii_alphabetic()) {
            if let Some(step) = step.take() {
                push_step(step, &numbers, &mut at, &mut start, origin, &mut out)?;
            }
            numbers.clear();
            let Some(c) = next else { break };
            step = Some(c);
            rest = &rest[1..];
            continue;
        }
        let end = rest
            .char_indices()
            .skip(1)
            .find(|(i, c)| {
                let is_exponent = rest[..*i].ends_with(['e', 'E']);
                !(c.is_ascii_digit()
                    || matches!(c, '.' | 'e' | 'E')
                    || matches!(c, '-' | '+') && is_exponent)
            })
            .map_or(rest.len(), |(i, _)| i);
        numbers.push(rest[..end].parse::<f64>().ok().filter(|n| n.abs() < 1e9)?);
        count += 1;
        if count > MAX_POINTS {
            return None;
        }
        rest = &rest[end..];
    }
    (!out.is_empty()).then_some(out)
}

fn push_step(
    step: char,
    numbers: &[f64],
    at: &mut (f64, f64),
    start: &mut (f64, f64),
    origin: (f64, f64),
    out: &mut String,
) -> Option<()> {
    let is_relative = step.is_ascii_lowercase();
    let size = match step.to_ascii_uppercase() {
        'M' | 'L' => 2,
        'H' | 'V' => 1,
        'C' => 6,
        'Q' => 4,
        'Z' => {
            out.push_str("<a:close/>");
            *at = *start;
            return Some(());
        }
        _ => return None,
    };
    if numbers.is_empty() || !numbers.len().is_multiple_of(size) {
        return None;
    }
    for (i, set) in numbers.chunks(size).enumerate() {
        let from = if is_relative { *at } else { (0.0, 0.0) };
        let mut points: Vec<(f64, f64)> = set
            .chunks(2)
            .filter(|p| p.len() == 2)
            .map(|p| (from.0 + p[0], from.1 + p[1]))
            .collect();
        match step.to_ascii_uppercase() {
            'H' => points.push((from.0 + set[0], at.1)),
            'V' => points.push((at.0, from.1 + set[0])),
            _ => {}
        }
        let tag = match (step.to_ascii_uppercase(), i) {
            ('M', 0) => "moveTo",
            ('C', _) => "cubicBezTo",
            ('Q', _) => "quadBezTo",
            _ => "lnTo",
        };
        let _ = write!(out, "<a:{tag}>");
        for (x, y) in &points {
            let _ = write!(
                out,
                r#"<a:pt x="{:.0}" y="{:.0}"/>"#,
                x - origin.0,
                y - origin.1
            );
        }
        let _ = write!(out, "</a:{tag}>");
        *at = *points.last()?;
        if tag == "moveTo" {
            *start = *at;
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawn_outlines_keep_their_points() {
        let steps = path_steps("M0 0l10,20h-5.5v1e1c1 1 2 2 3 3z", (0.0, 0.0)).unwrap();
        assert_eq!(steps.matches("<a:lnTo>").count(), 3);
        assert!(steps.contains(r#"<a:pt x="10" y="20"/>"#));
        assert!(steps.ends_with(r#"<a:pt x="8" y="33"/></a:cubicBezTo><a:close/>"#));
        assert_eq!(path_steps("M0 0 A1 1 0 0 0 1 1", (0.0, 0.0)), None);
        assert_eq!(path_steps("M0 é", (0.0, 0.0)), None);
    }
}
