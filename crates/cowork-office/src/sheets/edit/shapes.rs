//! Shapes, text boxes, lines, and buttons: making new ones, and changing the looks and settings of
//! every drawing on a sheet.
//!
//! Only what an operation names is changed in the XML of a drawing. The rest stays as it was.

use serde::Deserialize;

use super::cells::read_color;
use super::drawings::{self, Found, Place};
use super::objects::{DRAWING_MAIN, DRAWING_SPACE, EMU_PER_POINT};
use super::ops::{Action, present};
use super::{Editor, element, split_range};
use crate::sheets::drawings::read_anchor;
use crate::sheets::layout::{Metrics, drawing_rect};
use crate::sheets::model::Area;
use crate::sheets::styles::{Change, to_hex};
use crate::sheets::xml::Element;
use crate::slides::geometry::is_preset;

/// Names that are easier to write than those in the file.
const KINDS: [(&str, &str); 16] = [
    ("rectangle", "rect"),
    ("rounded_rectangle", "roundRect"),
    ("oval", "ellipse"),
    ("text_box", "rect"),
    ("button", "rect"),
    ("line", "line"),
    ("arrow", "straightConnector1"),
    ("elbow", "bentConnector3"),
    ("curve", "curvedConnector3"),
    ("right_arrow", "rightArrow"),
    ("left_arrow", "leftArrow"),
    ("up_arrow", "upArrow"),
    ("down_arrow", "downArrow"),
    ("star", "star5"),
    ("callout", "wedgeRoundRectCallout"),
    ("note", "foldedCorner"),
];
const DASHES: [&str; 11] = [
    "solid",
    "dot",
    "dash",
    "lgDash",
    "dashDot",
    "lgDashDot",
    "lgDashDotDot",
    "sysDash",
    "sysDot",
    "sysDashDot",
    "sysDashDotDot",
];
const FRAME: &[&str] = &[
    "xfrm",
    "custGeom",
    "prstGeom",
    "noFill",
    "solidFill",
    "gradFill",
    "blipFill",
    "pattFill",
    "grpFill",
    "ln",
    "effectLst",
    "effectDag",
    "scene3d",
    "sp3d",
    "extLst",
];
const LINE: &[&str] = &[
    "noFill",
    "solidFill",
    "gradFill",
    "pattFill",
    "prstDash",
    "custDash",
    "round",
    "bevel",
    "miter",
    "headEnd",
    "tailEnd",
    "extLst",
];
const LETTERS: &[&str] = &[
    "ln",
    "noFill",
    "solidFill",
    "gradFill",
    "blipFill",
    "pattFill",
    "grpFill",
    "effectLst",
    "effectDag",
    "highlight",
    "uLnTx",
    "uLn",
    "uFillTx",
    "uFill",
    "latin",
    "ea",
    "cs",
    "sym",
    "hlinkClick",
    "hlinkMouseOver",
    "rtl",
    "extLst",
];
const FILLS: [&str; 6] = [
    "noFill",
    "solidFill",
    "gradFill",
    "blipFill",
    "pattFill",
    "grpFill",
];
const SIZES: std::ops::RangeInclusive<f64> = 0.0..=10_000.0;
const MAX_TEXT: usize = 32_767;
const MAX_ALT_TEXT: usize = 2_000;
const MAX_DRAWINGS: usize = 2_000;

/// How a shape looks and what it does. Every part is optional, and what is left out stays.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShapeLook {
    pub text: Option<String>,
    pub font: Option<String>,
    pub size: Option<f64>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub color: Option<String>,
    pub align: Option<String>,
    pub valign: Option<String>,
    pub fill: Option<String>,
    pub transparency: Option<f64>,
    pub line: Option<String>,
    pub line_width: Option<f64>,
    pub dash: Option<String>,
    pub start_arrow: Option<bool>,
    pub end_arrow: Option<bool>,
    pub rotation: Option<f64>,
    pub flip_horizontal: Option<bool>,
    pub flip_vertical: Option<bool>,
    pub hidden: Option<bool>,
    pub alt_text: Option<String>,
    #[serde(default, rename = "macro", deserialize_with = "present")]
    pub macro_name: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    pub link: Option<Option<String>>,
    pub link_tip: Option<String>,
    pub placement: Option<String>,
    pub keep_ratio: Option<bool>,
}

/// Where a drawing goes. What is left out stays as it is.
struct Spot<'a> {
    at: &'a Option<String>,
    by: (Option<f64>, Option<f64>),
    size: (Option<f64>, Option<f64>),
}

fn a(name: &str) -> Element {
    element("a:", name)
}

fn x(name: &str) -> Element {
    element("xdr:", name)
}

fn emu(points: f64) -> i64 {
    (points * EMU_PER_POINT).round() as i64
}

fn theme_color(name: &str) -> Element {
    a("schemeClr").with("val", name)
}

fn solid(color: Element) -> Element {
    a("solidFill").with_child(color)
}

fn outline_of(kind: &str) -> Result<&str, String> {
    let known = KINDS.iter().find(|k| k.0 == kind).map(|k| k.1);
    known.or(Some(kind).filter(|k| is_preset(k))).ok_or_else(|| {
        let names: Vec<&str> = KINDS.iter().map(|k| k.0).collect();
        format!(
            "There is no shape \"{kind}\". Use one of: {}, or a name of the file format such as chevron, cloud, or flowChartDecision.",
            names.join(", ")
        )
    })
}

/// Whether a shape is a line, which has two ends and no inside.
fn is_line(kind: &str) -> bool {
    matches!(kind, "arrow" | "elbow" | "curve") || kind == "line" || kind.contains("Connector")
}

fn styled(line: usize, fill: usize, letters: &str) -> Element {
    let reference =
        |name: &str, index: usize, color: Element| a(name).with("idx", index).with_child(color);
    let edge = theme_color("accent1").with_child(a("shade").with("val", 50_000));
    x("style")
        .with_child(reference("lnRef", line, edge))
        .with_child(reference("fillRef", fill, theme_color("accent1")))
        .with_child(reference("effectRef", 0, theme_color("accent1")))
        .with_child(
            a("fontRef")
                .with("idx", "minor")
                .with_child(theme_color(letters)),
        )
}

/// A new shape as Excel makes it.
fn new_shape(kind: &str, name: &str) -> Result<Element, String> {
    let outline = outline_of(kind)?;
    let is_line = is_line(kind);
    let look = x("cNvPr").with("id", 1).with("name", name);
    let frame = a("xfrm")
        .with_child(a("off").with("x", 0).with("y", 0))
        .with_child(a("ext").with("cx", 0).with("cy", 0));
    let mut properties = x("spPr")
        .with_child(frame)
        .with_child(a("prstGeom").with("prst", outline).with_child(a("avLst")));
    if is_line {
        let mut style = styled(1, 0, "tx1");
        if let Some(line) = style.child_mut("lnRef") {
            line.children.clear();
            line.push(theme_color("accent1"));
        }
        if kind == "arrow" {
            properties.push(a("ln").with_child(a("tailEnd").with("type", "triangle")));
        }
        let own = x("nvCxnSpPr").with_child(look).with_child(x("cNvCxnSpPr"));
        return Ok(x("cxnSp")
            .with("macro", "")
            .with_child(own)
            .with_child(properties)
            .with_child(style));
    }
    let mut kept = x("cNvSpPr");
    let style = match kind {
        "text_box" => {
            kept.set_attr("txBox", "1");
            let edge = theme_color("lt1").with_child(a("shade").with("val", 50_000));
            properties.push(solid(theme_color("lt1")));
            properties.push(a("ln").with("w", 9_525).with_child(solid(edge)));
            styled(0, 0, "dk1")
        }
        "button" => {
            let gray = |value: &str| a("srgbClr").with("val", value);
            properties.push(solid(gray("F0F0F0")));
            properties.push(a("ln").with("w", 9_525).with_child(solid(gray("A0A0A0"))));
            styled(0, 0, "dk1")
        }
        _ => styled(2, 1, "lt1"),
    };
    let is_box = kind == "text_box";
    let mut paragraph = a("p");
    if !is_box {
        paragraph.push(a("pPr").with("algn", "ctr"));
    }
    paragraph.push(a("endParaRPr").with("lang", "en-US").with("sz", 1_100));
    let body = x("txBody")
        .with_child(
            a("bodyPr")
                .with("vertOverflow", "clip")
                .with("horzOverflow", "clip")
                .with("rtlCol", 0)
                .with("anchor", if is_box { "t" } else { "ctr" }),
        )
        .with_child(a("lstStyle"))
        .with_child(paragraph);
    Ok(x("sp")
        .with("macro", "")
        .with("textlink", "")
        .with_child(x("nvSpPr").with_child(look).with_child(kept))
        .with_child(properties)
        .with_child(style)
        .with_child(body))
}

/// Gives an entry two corners in cells, whatever it had, and says how they follow the cells.
fn set_placement(anchor: &mut Element, placement: &str) -> Result<(), String> {
    let mode = match placement {
        "move_and_size" => None,
        "move" => Some("oneCell"),
        "free" => Some("absolute"),
        other => {
            return Err(format!(
                "\"{other}\" is not a placement. Use move_and_size, move, or free."
            ));
        }
    };
    let prefix = anchor.prefix().to_owned();
    let e = |name: &str| element(&prefix, name);
    let corner = |name: &str| {
        ["col", "colOff", "row", "rowOff"]
            .into_iter()
            .fold(e(name), |corner, part| {
                corner.with_child(e(part).with_text("0"))
            })
    };
    if anchor.child("from").is_none() || anchor.child("to").is_none() {
        for name in ["pos", "ext", "from", "to"] {
            anchor.remove_all(name);
        }
        for (index, name) in ["from", "to"].into_iter().enumerate() {
            let node = crate::sheets::xml::Node::Element(corner(name));
            anchor.children.insert(index, node);
        }
        anchor.name = format!("{prefix}twoCellAnchor");
    }
    match mode {
        Some(mode) => anchor.set_attr("editAs", mode),
        None => anchor.remove_attr("editAs"),
    }
    Ok(())
}

/// The content of an entry that can be changed. Content for newer programs has a second version
/// of itself for older ones, so it is left alone.
fn own_content(anchor: &mut Element) -> Result<&mut Element, String> {
    let is_own =
        |e: &Element| matches!(e.local(), "pic" | "graphicFrame" | "sp" | "grpSp" | "cxnSp");
    anchor
        .elements_mut()
        .find(|e| is_own(e))
        .ok_or_else(|| "This kind of drawing cannot be changed here.".to_owned())
}

fn properties_of(content: &mut Element) -> Option<&mut Element> {
    content.elements_mut().find_map(|e| e.child_mut("cNvPr"))
}

/// The part that holds the fill and the line. Charts and groups have none here.
fn frame_of(content: &mut Element) -> Result<&mut Element, String> {
    content
        .child_mut("spPr")
        .ok_or_else(|| "Charts and groups have no fill, line, or outline of their own here.".into())
}

fn color_element(color: [u8; 3]) -> Element {
    a("srgbClr").with("val", &to_hex(color)[1..])
}

/// Names from the drawing language that the part may not know yet.
fn declared(mut e: Element) -> Element {
    e.set_attr("xmlns:a", DRAWING_MAIN);
    e
}

fn set_fill(holder: &mut Element, color: &str, order: &[&str]) -> Result<(), String> {
    let color = read_color(color)?;
    if color == Change::Keep {
        return Ok(());
    }
    FILLS.iter().for_each(|name| holder.remove_all(name));
    let fill = match color {
        Change::Set(color) => solid(color_element(color)),
        _ => a("noFill"),
    };
    holder.insert_ordered(declared(fill), order);
    Ok(())
}

fn set_transparency(holder: &mut Element, share: f64) -> Result<(), String> {
    if !(0.0..=1.0).contains(&share) {
        return Err("\"transparency\" is between 0 and 1.".into());
    }
    let color = holder
        .child_mut("solidFill")
        .and_then(|f| f.elements_mut().next())
        .ok_or("Only a shape with a \"fill\" of its own can be transparent. Give the fill too.")?;
    color.remove_all("alpha");
    if share > 0.0 {
        let left = ((1.0 - share) * 100_000.0).round() as i64;
        color.push(declared(a("alpha").with("val", left)));
    }
    Ok(())
}

impl ShapeLook {
    fn changes_line(&self) -> bool {
        self.line.is_some()
            || self.line_width.is_some()
            || self.dash.is_some()
            || self.start_arrow.is_some()
            || self.end_arrow.is_some()
    }

    fn changes_text(&self) -> bool {
        self.text.is_some()
            || self.font.is_some()
            || self.size.is_some()
            || self.bold.is_some()
            || self.italic.is_some()
            || self.underline.is_some()
            || self.color.is_some()
            || self.align.is_some()
            || self.valign.is_some()
    }

    fn apply(&self, content: &mut Element) -> Result<(), String> {
        self.apply_settings(content)?;
        if self.fill.is_some() || self.transparency.is_some() {
            let frame = frame_of(content)?;
            if let Some(fill) = &self.fill {
                set_fill(frame, fill, FRAME)?;
            }
            if let Some(share) = self.transparency {
                set_transparency(frame, share)?;
            }
        }
        if self.changes_line() {
            self.apply_line(frame_of(content)?)?;
        }
        if self.changes_text() {
            self.apply_text(content)?;
        }
        Ok(())
    }

    fn apply_settings(&self, content: &mut Element) -> Result<(), String> {
        if let Some(name) = &self.macro_name {
            let name = name.as_deref().unwrap_or_default().trim();
            let is_name = name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'));
            if !is_name || name.chars().count() > 255 {
                return Err(format!(
                    "\"{name}\" is not the name of a macro. Write it like \"Update\" or \"Module1.Update\"."
                ));
            }
            let name = match name {
                "" => String::new(),
                name => format!("[0]!{name}"),
            };
            content.set_attr("macro", &name);
        }
        let is_group = content.local() == "grpSp";
        if let Some(properties) = properties_of(content) {
            match self.hidden {
                Some(true) => properties.set_attr("hidden", "1"),
                Some(false) => properties.remove_attr("hidden"),
                None => {}
            }
            if let Some(text) = &self.alt_text {
                let text: String = text.chars().take(MAX_ALT_TEXT).collect();
                properties.set_attr("descr", &text);
            }
        }
        if let Some(keeps) = self.keep_ratio {
            set_ratio(content, keeps);
        }
        if self.rotation.is_none() && self.flip_horizontal.is_none() && self.flip_vertical.is_none()
        {
            return Ok(());
        }
        let holder = content.child_mut(if is_group { "grpSpPr" } else { "spPr" });
        let holder = holder.ok_or("A chart cannot be turned or mirrored.")?;
        if holder.child("xfrm").is_none() {
            holder.insert_ordered(declared(a("xfrm")), FRAME);
        }
        let Some(frame) = holder.child_mut("xfrm") else {
            return Ok(());
        };
        if let Some(degrees) = self.rotation {
            if !degrees.is_finite() {
                return Err("\"rotation\" is a number of degrees.".into());
            }
            match (degrees.rem_euclid(360.0) * 60_000.0).round() as i64 {
                0 => frame.remove_attr("rot"),
                turn => frame.set_attr("rot", &turn.to_string()),
            }
        }
        for (name, value) in [
            ("flipH", self.flip_horizontal),
            ("flipV", self.flip_vertical),
        ] {
            match value {
                Some(true) => frame.set_attr(name, "1"),
                Some(false) => frame.remove_attr(name),
                None => {}
            }
        }
        Ok(())
    }

    fn apply_line(&self, frame: &mut Element) -> Result<(), String> {
        if frame.child("ln").is_none() {
            frame.insert_ordered(declared(a("ln")), FRAME);
        }
        let Some(line) = frame.child_mut("ln") else {
            return Ok(());
        };
        if let Some(color) = &self.line {
            set_fill(line, color, LINE)?;
        }
        if let Some(width) = self.line_width {
            if !(0.0..=1584.0).contains(&width) {
                return Err("\"line_width\" is between 0 and 1584 points.".into());
            }
            line.set_attr("w", &emu(width).to_string());
        }
        if let Some(dash) = &self.dash {
            if !DASHES.contains(&dash.as_str()) {
                return Err(format!(
                    "\"{dash}\" is not a kind of line. Use one of: {}.",
                    DASHES.join(", ")
                ));
            }
            line.remove_all("prstDash");
            line.remove_all("custDash");
            line.insert_ordered(declared(a("prstDash").with("val", dash)), LINE);
        }
        for (name, is_on) in [("headEnd", self.start_arrow), ("tailEnd", self.end_arrow)] {
            let Some(is_on) = is_on else { continue };
            line.remove_all(name);
            if is_on {
                line.insert_ordered(declared(a(name).with("type", "triangle")), LINE);
            }
        }
        Ok(())
    }

    fn apply_text(&self, content: &mut Element) -> Result<(), String> {
        if content.local() != "sp" {
            return Err("Only shapes and text boxes hold text.".into());
        }
        if content.child("txBody").is_none() {
            let body = element(content.prefix(), "txBody")
                .with_child(declared(a("bodyPr").with("anchor", "t")))
                .with_child(declared(a("lstStyle")))
                .with_child(declared(a("p")));
            content.push(body);
        }
        let Some(body) = content.child_mut("txBody") else {
            return Ok(());
        };
        if let Some(valign) = &self.valign {
            let anchor = match valign.as_str() {
                "top" => "t",
                "center" | "middle" => "ctr",
                "bottom" => "b",
                other => {
                    return Err(format!(
                        "\"{other}\" is not a value for \"valign\". Use top, center, or bottom."
                    ));
                }
            };
            if let Some(properties) = body.child_mut("bodyPr") {
                properties.set_attr("anchor", anchor);
            }
        }
        if let Some(text) = &self.text {
            if text.chars().count() > MAX_TEXT {
                return Err(format!("A shape holds at most {MAX_TEXT} characters."));
            }
            set_text(body, text);
        }
        if let Some(align) = &self.align {
            let align = match align.as_str() {
                "left" => "l",
                "center" => "ctr",
                "right" => "r",
                "justify" => "just",
                other => {
                    return Err(format!(
                        "\"{other}\" is not a value for \"align\". Use left, center, right, or justify."
                    ));
                }
            };
            for paragraph in body.elements_mut().filter(|e| e.local() == "p") {
                paragraph
                    .ensure_ordered("pPr", &["pPr", "br", "r", "fld", "endParaRPr"])
                    .set_attr("algn", align);
            }
        }
        if let Some(size) = self.size
            && !(1.0..=4000.0).contains(&size)
        {
            return Err("A font size is between 1 and 4000.".into());
        }
        for paragraph in body.elements_mut().filter(|e| e.local() == "p") {
            for part in paragraph.elements_mut() {
                match part.local() {
                    "endParaRPr" => self.apply_letters(part)?,
                    "r" | "fld" | "br" => {
                        let letters = part.ensure_ordered("rPr", &["rPr", "pPr", "t"]);
                        self.apply_letters(letters)?;
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn apply_letters(&self, letters: &mut Element) -> Result<(), String> {
        if let Some(size) = self.size {
            letters.set_attr("sz", &((size * 100.0).round() as i64).to_string());
        }
        for (name, value) in [("b", self.bold), ("i", self.italic)] {
            if let Some(value) = value {
                letters.set_attr(name, if value { "1" } else { "0" });
            }
        }
        if let Some(underline) = self.underline {
            letters.set_attr("u", if underline { "sng" } else { "none" });
        }
        if let Some(color) = &self.color {
            set_fill(letters, color, LETTERS)?;
        }
        if let Some(font) = &self.font {
            for name in ["latin", "cs"] {
                letters.remove_all(name);
                letters.insert_ordered(declared(a(name).with("typeface", font)), LETTERS);
            }
        }
        Ok(())
    }
}

fn set_ratio(content: &mut Element, keeps: bool) {
    let kind = content.local().to_owned();
    let (holder, locks) = match kind.as_str() {
        "sp" => ("cNvSpPr", "spLocks"),
        "pic" => ("cNvPicPr", "picLocks"),
        "cxnSp" => ("cNvCxnSpPr", "cxnSpLocks"),
        "grpSp" => ("cNvGrpSpPr", "grpSpLocks"),
        _ => ("cNvGraphicFramePr", "graphicFrameLocks"),
    };
    let own = content.elements_mut().find_map(|e| e.child_mut(holder));
    let Some(own) = own else { return };
    if keeps && own.child(locks).is_none() {
        own.insert_ordered(declared(a(locks)), &[locks, "stCxn", "endCxn", "extLst"]);
    }
    if let Some(own) = own.child_mut(locks) {
        match keeps {
            true => own.set_attr("noChangeAspect", "1"),
            false => own.remove_attr("noChangeAspect"),
        }
    }
}

/// Replaces the text. The first letters and the first paragraph give their looks to all of it.
fn set_text(body: &mut Element, text: &str) {
    let first = body.child("p").cloned().unwrap_or_else(|| declared(a("p")));
    let prefix = first.prefix().to_owned();
    let run = first
        .elements()
        .find(|e| matches!(e.local(), "r" | "fld"))
        .and_then(|r| r.child("rPr"))
        .or_else(|| first.child("endParaRPr"))
        .cloned();
    let letters = |name: &str| {
        let mut e = run.clone().unwrap_or_default();
        e.name = format!("{prefix}{name}");
        e
    };
    body.remove_all("p");
    for line in text.replace("\r\n", "\n").split(['\n', '\r']) {
        let mut paragraph = first.clone();
        paragraph.retain_elements(|e| e.local() == "pPr");
        if line.is_empty() {
            paragraph.push(letters("endParaRPr"));
        } else {
            let run = element(&prefix, "r")
                .with_child(letters("rPr"))
                .with_child(element(&prefix, "t").with_text(line));
            paragraph.push(run);
        }
        body.push(paragraph);
    }
}

fn check_size(size: (Option<f64>, Option<f64>)) -> Result<(), String> {
    let mut given = [size.0, size.1].into_iter().flatten();
    if given.all(|v| SIZES.contains(&v)) {
        Ok(())
    } else {
        Err("\"width\" and \"height\" are points between 0 and 10000.".into())
    }
}

impl Editor<'_> {
    pub fn add_shape(&mut self, action: &Action) -> Result<String, String> {
        let Action::AddShape {
            sheet,
            kind,
            at,
            dx,
            dy,
            width,
            height,
            name,
            look,
        } = action
        else {
            return Err("This does not add a shape.".into());
        };
        let own = match sheet {
            Some(sheet) => Some(sheet.clone()),
            None => split_range(at)?.0,
        };
        let sheet = self.sheet(&own)?;
        let own = Some(self.sheet_name(sheet).to_owned());
        let (place, area) = self.place(at, &own)?;
        if place != sheet {
            return Err("\"at\" is on another sheet than \"sheet\".".into());
        }
        check_size((*width, *height))?;
        let usual = match kind.as_str() {
            "button" => "Button 1".to_owned(),
            "text_box" => "TextBox 1".to_owned(),
            kind if is_line(kind) => "Straight Connector 1".to_owned(),
            _ => "Shape 1".to_owned(),
        };
        let name = name.clone().filter(|n| !n.trim().is_empty());
        let name = name.unwrap_or(usual);
        let mut shape = new_shape(kind, &name)?;
        look.apply(&mut shape)?;
        let mut anchor = x("twoCellAnchor")
            .with("xmlns:xdr", DRAWING_SPACE)
            .with("xmlns:a", DRAWING_MAIN)
            .with_child(shape)
            .with_child(x("clientData"));
        set_placement(
            &mut anchor,
            look.placement.as_deref().unwrap_or("move_and_size"),
        )?;
        let book = self.file.read()?;
        let metrics = Metrics::new(&book, &book.sheets[sheet]);
        let spot = Place {
            x: (metrics.x(area.left) + dx.unwrap_or(0.0)).max(0.0),
            y: (metrics.y(area.top) + dy.unwrap_or(0.0)).max(0.0),
            width: width.unwrap_or(120.0),
            height: height.unwrap_or(if is_line(kind) { 0.0 } else { 40.0 }),
        };
        drawings::put(&mut anchor, &metrics, &spot, true);
        let part = self.drawing_part(sheet)?;
        let mut doc = self.document(&part)?;
        if doc.root.elements().count() >= MAX_DRAWINGS {
            return Err("The sheet has too many drawings.".into());
        }
        let stem = name
            .trim_end_matches(|c: char| c.is_ascii_digit())
            .trim_end();
        let stem = if stem.is_empty() { &name } else { stem };
        let name = drawings::number(&mut anchor, &doc.root, stem, &name);
        if let Some(link) = &look.link {
            self.link_shape(
                &part,
                &mut anchor,
                link.as_deref(),
                look.link_tip.as_deref(),
            )?;
        }
        doc.root.push(anchor);
        self.file.package.set(&part, doc.to_xml());
        Ok(format!(
            "Added \"{name}\" at {}.",
            self.name_of(sheet, Area::cell(area.top, area.left))
        ))
    }

    pub fn change_shape(&mut self, action: &Action) -> Result<String, String> {
        let Action::ChangeShape {
            sheet,
            name,
            nth,
            new_name,
            kind,
            order,
            at,
            dx,
            dy,
            width,
            height,
            look,
        } = action
        else {
            return Err("This does not change a shape.".into());
        };
        let sheet = self.sheet(sheet)?;
        check_size((*width, *height))?;
        let owner = self.file.sheets[sheet].part.clone();
        let found = drawings::find(&mut self.file.package, &owner, name, *nth)?;
        let mut doc = self.document(&found.part)?;
        let anchor = doc.root.elements_mut().nth(found.index);
        let anchor = anchor.ok_or("The drawing is missing.")?;
        let content = own_content(anchor)?;
        look.apply(content)?;
        if let Some(kind) = kind {
            let outline = outline_of(kind)?;
            let is_same = (content.local() == "cxnSp") == is_line(kind);
            if !is_same {
                return Err("A line cannot become a shape with an inside, or the other way around. Add a new one.".into());
            }
            let frame = frame_of(content)?;
            frame.remove_all("custGeom");
            frame.remove_all("prstGeom");
            let new = a("prstGeom").with("prst", outline).with_child(a("avLst"));
            frame.insert_ordered(declared(new), FRAME);
        }
        if let Some(new_name) = new_name.as_deref() {
            if new_name.trim().is_empty() || new_name.chars().count() > 255 {
                return Err("A name has between 1 and 255 characters.".into());
            }
            if let Some(properties) = properties_of(content) {
                properties.set_attr("name", new_name);
            }
        }
        if let Some(link) = &look.link {
            self.link_shape(
                &found.part,
                anchor,
                link.as_deref(),
                look.link_tip.as_deref(),
            )?;
        }
        let spot = Spot {
            at,
            by: (*dx, *dy),
            size: (*width, *height),
        };
        self.settle(sheet, anchor, &spot, look.placement.as_deref())?;
        if let Some(order) = order {
            reorder(&mut doc.root, &found, order)?;
        }
        self.file.package.set(&found.part, doc.to_xml());
        Ok(format!(
            "Changed \"{name}\" on sheet \"{}\".",
            self.sheet_name(sheet)
        ))
    }

    /// Moves, resizes, and ties a drawing to cells in another way.
    fn settle(
        &mut self,
        sheet: usize,
        anchor: &mut Element,
        spot: &Spot<'_>,
        placement: Option<&str>,
    ) -> Result<(), String> {
        let is_moved = spot.at.is_some();
        if !is_moved && (spot.by.0.is_some() || spot.by.1.is_some()) {
            return Err("\"dx\" and \"dy\" need the cell \"at\".".into());
        }
        if !is_moved && spot.size == (None, None) && placement.is_none() {
            return Ok(());
        }
        let book = self.file.read()?;
        let metrics = Metrics::new(&book, &book.sheets[sheet]);
        let (mut left, mut top, w, h) = drawing_rect(&metrics, &read_anchor(anchor));
        if let Some(at) = spot.at {
            let own = Some(self.sheet_name(sheet).to_owned());
            let (place, area) = self.place(at, &own)?;
            if place != sheet {
                return Err("\"at\" has to be on the sheet of the drawing.".into());
            }
            left = metrics.x(area.left) + spot.by.0.unwrap_or(0.0);
            top = metrics.y(area.top) + spot.by.1.unwrap_or(0.0);
        }
        if let Some(placement) = placement {
            set_placement(anchor, placement)?;
        }
        let place = Place {
            x: left.max(0.0),
            y: top.max(0.0),
            width: spot.size.0.unwrap_or(w),
            height: spot.size.1.unwrap_or(h),
        };
        drawings::put(anchor, &metrics, &place, is_moved || placement.is_some());
        Ok(())
    }

    /// Lets a click on a drawing open a link, or no longer.
    fn link_shape(
        &mut self,
        part: &str,
        anchor: &mut Element,
        link: Option<&str>,
        tip: Option<&str>,
    ) -> Result<(), String> {
        let id = match link {
            None => None,
            Some(address) => Some(match self.check_link(address)? {
                Some(place) => {
                    let place = format!("#{place}");
                    let package = &mut self.file.package;
                    package.add_place_link(part, "hyperlink", &place)?
                }
                None => {
                    let package = &mut self.file.package;
                    package.add_external_link(part, "hyperlink", address)?
                }
            }),
        };
        let content = own_content(anchor)?;
        let Some(properties) = properties_of(content) else {
            return Ok(());
        };
        let old = properties
            .child("hlinkClick")
            .and_then(|link| link.rel_id("id"));
        properties.remove_all("hlinkClick");
        if let Some(id) = id {
            let mut item = declared(a("hlinkClick"))
                .with("xmlns:r", crate::sheets::package::RELATIONSHIPS)
                .with("r:id", id);
            if let Some(tip) = tip.filter(|t| !t.is_empty()) {
                item.set_attr("tooltip", &tip.chars().take(255).collect::<String>());
            }
            properties.insert_ordered(item, &["hlinkClick", "hlinkHover", "extLst"]);
        }
        if let Some(old) = old {
            self.file.package.remove_relationship(part, &old)?;
        }
        Ok(())
    }
}

/// Moves a drawing in front of others or behind them. The last one in the file is in front.
fn reorder(root: &mut Element, found: &Found, order: &str) -> Result<(), String> {
    let count = root.elements().count();
    let to = match order {
        "front" => count - 1,
        "back" => 0,
        "forward" => (found.index + 1).min(count - 1),
        "backward" => found.index.saturating_sub(1),
        other => {
            return Err(format!(
                "\"{other}\" is not an order. Use front, back, forward, or backward."
            ));
        }
    };
    let mut entries: Vec<Element> = root.elements().cloned().collect();
    let entry = entries.remove(found.index);
    entries.insert(to, entry);
    for (slot, entry) in root.elements_mut().zip(entries) {
        *slot = entry;
    }
    Ok(())
}
