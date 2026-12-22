//! Adding, moving, and formatting shapes, lines, and pictures.

use std::collections::HashMap;

use data_encoding::BASE64;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::words::{BoxFormat, ParagraphFormat, RunFormat, body_of, write_text};
use super::{Args, Editor, Named, at_mut, element_at};
use crate::render::Rect;
use crate::render::image::ImageData;
use crate::slides::deck::Placeholder;
use crate::slides::geometry::{is_preset, preset_names};
use crate::slides::theme::contrast;
use crate::slides::xml::{Element, Node, escape, snippet};

const MAX_PICTURE_BYTES: usize = 50 * 1024 * 1024;

pub(super) const FILLS: [&str; 6] = [
    "noFill",
    "solidFill",
    "gradFill",
    "blipFill",
    "pattFill",
    "grpFill",
];
pub(super) const BEFORE_FILL: [&str; 3] = ["xfrm", "custGeom", "prstGeom"];
pub(super) const BEFORE_LINE: [&str; 9] = [
    "xfrm",
    "custGeom",
    "prstGeom",
    "noFill",
    "solidFill",
    "gradFill",
    "blipFill",
    "pattFill",
    "grpFill",
];
const BEFORE_EFFECTS: [&str; 10] = [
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
];

/// Everyday shape names with PowerPoint's own.
const SHAPE_NAMES: [(&str, &str); 20] = [
    ("rectangle", "rect"),
    ("rounded_rectangle", "roundRect"),
    ("oval", "ellipse"),
    ("circle", "ellipse"),
    ("arrow", "rightArrow"),
    ("right_arrow", "rightArrow"),
    ("left_arrow", "leftArrow"),
    ("up_arrow", "upArrow"),
    ("down_arrow", "downArrow"),
    ("star", "star5"),
    ("callout", "wedgeRoundRectCallout"),
    ("speech_bubble", "wedgeRoundRectCallout"),
    ("pentagon_arrow", "homePlate"),
    ("cylinder", "can"),
    ("right_triangle", "rtTriangle"),
    ("cross", "plus"),
    ("ring", "donut"),
    ("process", "flowChartProcess"),
    ("decision", "flowChartDecision"),
    ("terminator", "flowChartTerminator"),
];

const DASHES: [(&str, &str); 4] = [
    ("solid", "solid"),
    ("dash", "dash"),
    ("dot", "sysDot"),
    ("dash_dot", "dashDot"),
];

pub fn to_emu(points: f32) -> String {
    format!("{:.0}", f64::from(points) * 12_700.0)
}

pub fn emu_attr(e: &Element, name: &str) -> f32 {
    e.attr(name).map(crate::slides::emu).unwrap_or(0.0)
}

/// The element that holds a shape's position, added when missing.
pub(super) fn xfrm_of(shape: &mut Element) -> Result<&mut Element, String> {
    match shape.local() {
        "graphicFrame" => Ok(shape.ensure("p:xfrm", &["nvGraphicFramePr"])),
        "grpSp" => Ok(shape
            .ensure("p:grpSpPr", &["nvGrpSpPr"])
            .ensure("a:xfrm", &[])),
        "sp" | "pic" | "cxnSp" => Ok(shape
            .ensure("p:spPr", &["nvSpPr", "nvPicPr", "nvCxnSpPr", "blipFill"])
            .ensure("a:xfrm", &[])),
        _ => Err("This shape cannot be moved.".into()),
    }
}

/// Turns a shape to an angle in degrees.
fn turn(xfrm: &mut Element, rotation: f32) {
    let turn = (f64::from(rotation).rem_euclid(360.0) * 60_000.0).round() % 21_600_000.0;
    if turn == 0.0 {
        xfrm.unset("rot");
    } else {
        xfrm.set("rot", format!("{turn:.0}"));
    }
}

/// Mirrors a shape from left to right and from top to bottom, or stops doing so.
pub(super) fn flip(xfrm: &mut Element, flips: [Option<bool>; 2]) {
    for (name, value) in ["flipH", "flipV"].into_iter().zip(flips) {
        match value {
            Some(true) => xfrm.set(name, "1"),
            Some(false) => xfrm.unset(name),
            None => {}
        }
    }
}

/// Writes a position. For a group the inside keeps its own coordinates, so it scales along.
pub(super) fn write_rect(xfrm: &mut Element, rect: Rect, is_group: bool) {
    let old = Rect::new(
        xfrm.child("off").map_or(0.0, |e| emu_attr(e, "x")),
        xfrm.child("off").map_or(0.0, |e| emu_attr(e, "y")),
        xfrm.child("ext").map_or(rect.w, |e| emu_attr(e, "cx")),
        xfrm.child("ext").map_or(rect.h, |e| emu_attr(e, "cy")),
    );
    let mut pair = |name: &str, before: &[&str], a: (&str, f32), b: (&str, f32)| {
        let e = xfrm.ensure(name, before);
        e.set(a.0, to_emu(a.1));
        e.set(b.0, to_emu(b.1));
    };
    pair("a:off", &[], ("x", rect.x), ("y", rect.y));
    pair("a:ext", &["off"], ("cx", rect.w), ("cy", rect.h));
    if is_group {
        if xfrm.child("chOff").is_none() {
            let e = xfrm.ensure("a:chOff", &["off", "ext"]);
            e.set("x", to_emu(old.x));
            e.set("y", to_emu(old.y));
        }
        if xfrm.child("chExt").is_none() {
            let e = xfrm.ensure("a:chExt", &["off", "ext", "chOff"]);
            e.set("cx", to_emu(old.w));
            e.set("cy", to_emu(old.h));
        }
    }
}

/// Gives a shape its own position when it only inherits one.
pub fn pin(shape: &mut Element, rect: Rect) -> Result<(), String> {
    let is_group = shape.is("grpSp");
    let xfrm = xfrm_of(shape)?;
    if xfrm.child("off").is_none() || xfrm.child("ext").is_none() {
        write_rect(xfrm, rect, is_group);
    }
    Ok(())
}

/// Names and descriptions go into attributes of the shape's own properties.
pub(super) fn properties_of(shape: &mut Element) -> Result<&mut Element, String> {
    shape
        .elements_mut()
        .find(|e| e.local().starts_with("nv") && e.local().ends_with("Pr"))
        .and_then(|e| e.child_mut("cNvPr"))
        .ok_or_else(|| "The shape has no name.".into())
}

struct Placement {
    x: f32,
    y: f32,
    width: f32,
    height: Option<f32>,
}

fn placement(args: &Args<'_>) -> Result<Placement, String> {
    let need = |value: Option<f32>, key: &str| {
        value.ok_or_else(|| format!("'{key}' is required (in points)."))
    };
    Ok(Placement {
        x: need(args.number("x")?, "x")?,
        y: need(args.number("y")?, "y")?,
        width: need(args.size("width")?, "width")?,
        height: args.size("height")?,
    })
}

/// The frame of a new shape's XML, up to and including its position.
pub fn frame(rect: Rect) -> String {
    format!(
        r#"<a:xfrm><a:off x="{}" y="{}"/><a:ext cx="{}" cy="{}"/></a:xfrm>"#,
        to_emu(rect.x),
        to_emu(rect.y),
        to_emu(rect.w),
        to_emu(rect.h)
    )
}

/// The part of a picture to cut off so that it fills a box of another shape without stretching.
fn cover(image: (f32, f32), rect: Rect) -> Option<Element> {
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return None;
    }
    let (picture, target) = (image.0 / image.1, rect.w / rect.h);
    let mut e = Element::new("a:srcRect");
    let mut cut = |a: &str, b: &str, share: f32| {
        let value = format!("{:.0}", share / 2.0 * 100_000.0);
        e.set(a, value.clone());
        e.set(b, value);
    };
    if (picture - target).abs() < 0.01 {
        return None;
    }
    if picture > target {
        cut("l", "r", 1.0 - target / picture);
    } else {
        cut("t", "b", 1.0 - picture / target);
    }
    Some(e)
}

/// The number a shape gives the connection point in the middle of a side (top, left, bottom, right).
/// `None` when the shape has its points elsewhere, so that PowerPoint does not reroute the line.
fn connection_site(shape: &Element, side: u8) -> Option<u8> {
    let kind = match shape.local() {
        "sp" | "pic" => shape
            .path(&["spPr", "prstGeom"])
            .map_or(Some("rect"), |g| g.attr("prst"))
            .filter(|_| shape.path(&["spPr", "custGeom"]).is_none())?,
        "graphicFrame" => "rect",
        _ => return None,
    };
    match kind {
        "rect"
        | "roundRect"
        | "diamond"
        | "plus"
        | "flowChartProcess"
        | "flowChartDecision"
        | "flowChartAlternateProcess"
        | "flowChartTerminator"
        | "flowChartPredefinedProcess" => Some(side),
        // Circles also have points at the corners.
        "ellipse" | "flowChartConnector" => Some(side * 2),
        _ => None,
    }
}

impl Editor<'_> {
    /// Checks a picture and stores it once per file. Returns its part and size in pixels.
    pub(super) fn store_picture(
        &mut self,
        args: &Args<'_>,
    ) -> Result<(String, (f32, f32)), String> {
        let bytes = match (args.text("path")?, args.text("data")?) {
            (Some(path), None) => self
                .files
                .get(path)
                .cloned()
                .ok_or_else(|| format!("The picture '{path}' was not found."))?,
            (None, Some(data)) => {
                let data = data.rsplit(',').next().unwrap_or(data);
                BASE64
                    .decode(data.trim().as_bytes())
                    .map_err(|_| "'data' is not valid base64.")?
            }
            _ => return Err("Give the picture's file in 'path'.".into()),
        };
        self.store_picture_bytes(bytes)
    }

    pub(super) fn store_picture_bytes(
        &mut self,
        bytes: Vec<u8>,
    ) -> Result<(String, (f32, f32)), String> {
        if bytes.len() > MAX_PICTURE_BYTES {
            return Err("The picture is larger than 50 MiB.".into());
        }
        let image =
            ImageData::decode(&bytes).map_err(|e| format!("The picture cannot be used: {e}"))?;
        let size = (image.width as f32, image.height as f32);
        let (extension, kind) = picture_type(&bytes)
            .ok_or("PowerPoint cannot show this kind of picture. Use PNG, JPEG, GIF, BMP, TIFF, EMF, or WMF.")?;
        let digest = data_encoding::HEXLOWER.encode(&Sha256::digest(&bytes)[..12]);
        let part = format!("ppt/media/image-{digest}.{extension}");
        if !self.deck.package.has(&part) {
            self.deck.package.put_bytes(&part, bytes);
            self.deck.package.set_default_type(extension, kind)?;
        }
        Ok((part, size))
    }

    /// Reads a fill: "none", a color, a gradient, or a picture.
    pub(super) fn fill(&mut self, part: &str, value: &Value) -> Result<Element, String> {
        let solid = |color: &str| -> Result<Element, String> {
            let mut fill = Element::new("a:solidFill");
            fill.push(super::color_element(color)?);
            Ok(fill)
        };
        match value {
            Value::String(text) if text == "none" => Ok(Element::new("a:noFill")),
            Value::String(text) => solid(text),
            Value::Object(_) => {
                let args = Args::of(value, "'fill'")?;
                if let Some(path) = args.text("picture")? {
                    let bytes = self
                        .files
                        .get(path)
                        .cloned()
                        .ok_or_else(|| format!("The picture '{path}' was not found."))?;
                    args.finish()?;
                    let (target, _) = self.store_picture_bytes(bytes)?;
                    let id = self.deck.package.relate(part, "image", &target)?;
                    return snippet(&format!(
                        r#"<a:blipFill dpi="0" rotWithShape="1"><a:blip r:embed="{}"/><a:srcRect/><a:stretch><a:fillRect/></a:stretch></a:blipFill>"#,
                        escape(&id)
                    ));
                }
                let transparency = args.number("transparency")?.unwrap_or(0.0);
                if !(0.0..=100.0).contains(&transparency) {
                    return Err("'transparency' is a percentage from 0 to 100.".into());
                }
                let mut fill = match (args.text("color")?, args.list("colors")?) {
                    (Some(color), None) => solid(color)?,
                    (None, Some(colors)) => {
                        if !(2..=10).contains(&colors.len()) {
                            return Err("A gradient needs 2 to 10 'colors'.".into());
                        }
                        let mut stops = Element::new("a:gsLst");
                        for (i, color) in colors.iter().enumerate() {
                            let color = color.as_str().ok_or("Each color must be text.")?;
                            let at = i * 100_000 / (colors.len() - 1);
                            stops
                                .push(Element::new("a:gs").with(&[("pos", &at.to_string())]))
                                .push(super::color_element(color)?);
                        }
                        let angle = args.number("angle")?.unwrap_or(90.0).rem_euclid(360.0);
                        let mut fill = Element::new("a:gradFill").with(&[("rotWithShape", "1")]);
                        fill.push(stops);
                        let angle = format!("{:.0}", angle * 60_000.0);
                        fill.push(Element::new("a:lin").with(&[("ang", &angle), ("scaled", "0")]));
                        fill
                    }
                    _ => {
                        return Err(
                            "'fill' needs 'color', 'colors' (a gradient), or 'picture'.".into()
                        );
                    }
                };
                if transparency > 0.0 {
                    let alpha = format!("{:.0}", (100.0 - transparency) * 1000.0);
                    fill.walk_mut(&mut |e| {
                        if matches!(e.local(), "srgbClr" | "schemeClr") {
                            e.push(Element::new("a:alpha").with(&[("val", &alpha)]));
                        }
                    });
                }
                args.finish()?;
                Ok(fill)
            }
            _ => Err("'fill' must be \"none\", a color, or an object.".into()),
        }
    }

    /// Applies `fill`, `line`, and `shadow` to a shape's properties.
    fn paint(&mut self, part: &str, id: &str, args: &Args<'_>) -> Result<bool, String> {
        let fill = args
            .get("fill")
            .map(|value| self.fill(part, value))
            .transpose()?;
        let line = args.get("line").map(LineFormat::read).transpose()?;
        let shadow = args.flag("shadow")?;
        if fill.is_none() && line.is_none() && shadow.is_none() {
            return Ok(false);
        }
        let old = self.peek(part, id)?;
        self.change(part, id, |shape| {
            let is_line = shape.is("cxnSp");
            let name = match shape.local() {
                "sp" | "pic" | "cxnSp" => "p:spPr",
                "grpSp" => "p:grpSpPr",
                _ => {
                    return Err(
                        "Tables, charts, and diagrams have no fill of their own. Format table cells with set_table_cells."
                            .into(),
                    );
                }
            };
            let properties = shape.ensure(name, &["nvSpPr", "nvPicPr", "nvCxnSpPr", "blipFill"]);
            if let Some(fill) = &fill {
                if is_line {
                    return Err("A line has no fill. Use 'line' with a color.".into());
                }
                properties.remove_any(&FILLS);
                properties.insert_after(&BEFORE_FILL, fill.clone());
            }
            if let Some(line) = &line {
                line.write(properties.ensure("a:ln", &BEFORE_LINE));
            }
            if let Some(shadow) = shadow {
                properties.remove_any(&["effectLst", "effectDag"]);
                let mut effects = Element::new("a:effectLst");
                if shadow {
                    effects.push(snippet(
                        r#"<a:outerShdw blurRad="101600" dist="38100" dir="5400000" algn="t" rotWithShape="0"><a:srgbClr val="000000"><a:alpha val="25000"/></a:srgbClr></a:outerShdw>"#,
                    )?);
                }
                properties.insert_after(&BEFORE_EFFECTS, effects);
            }
            Ok(())
        })?;
        self.drop_links(part, &old)?;
        Ok(true)
    }

    pub(super) fn format_shape(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (part, id) = self.shape(args)?;
        let mut changed = self.paint(&part, &id, args)?;
        if let Some(kind) = args.text("geometry")? {
            let kind = preset_name(kind)?;
            self.change(&part, &id, |shape| {
                if !matches!(shape.local(), "sp" | "pic") {
                    return Err("Only shapes and pictures have a geometry.".into());
                }
                let properties = shape.ensure("p:spPr", &["nvSpPr", "nvPicPr", "blipFill"]);
                properties.remove_any(&["custGeom", "prstGeom"]);
                let mut geometry = Element::new("a:prstGeom").with(&[("prst", kind)]);
                geometry.push(Element::new("a:avLst"));
                properties.insert_after(&["xfrm"], geometry);
                Ok(())
            })?;
            changed = true;
        }
        if let Some(radius) = args.number("corner_radius")? {
            let shape = self.drawn(&part, &id)?;
            let side = shape.rect.w.min(shape.rect.h).max(1.0);
            let share = (radius.max(0.0) / side * 100_000.0).min(50_000.0);
            self.change(&part, &id, |shape| {
                let list = shape
                    .path_mut(&["spPr", "prstGeom"])
                    .filter(|g| g.attr("prst") == Some("roundRect"))
                    .ok_or("'corner_radius' works on rounded rectangles. Set 'geometry' to 'roundRect' too.")?
                    .ensure("a:avLst", &[]);
                list.children.clear();
                list.push(
                    Element::new("a:gd")
                        .with(&[("name", "adj"), ("fmla", &format!("val {share:.0}"))]),
                );
                Ok(())
            })?;
            changed = true;
        }
        if !changed {
            return Err(
                "Say what to change: 'fill', 'line', 'shadow', 'geometry', or 'corner_radius'. Use format_text for text."
                    .into(),
            );
        }
        Ok(json!({ "slide": self.slide_id(&part), "shape": id }))
    }

    /// Converts a place on the slide to the coordinates a shape inside groups uses.
    pub(super) fn within_groups(&self, part: &str, id: &str, rect: Rect) -> Result<Rect, String> {
        let path = self.path_of(part, id)?;
        let doc = self.deck.package.xml(part)?;
        let Some(mut e) = crate::slides::deck::shape_tree(&doc) else {
            return Ok(rect);
        };
        let mut rect = rect;
        for step in &path[..path.len() - 1] {
            let Some(inner) = e.children.get(*step).and_then(element_at) else {
                break;
            };
            e = inner;
            let Some(xfrm) = e
                .is("grpSp")
                .then(|| e.path(&["grpSpPr", "xfrm"]))
                .flatten()
            else {
                continue;
            };
            let turned = xfrm.num("rot").unwrap_or(0.0) != 0.0
                || xfrm.flag("flipH") == Some(true)
                || xfrm.flag("flipV") == Some(true);
            if turned {
                return Err(
                    "The shape is in a rotated or flipped group. Move the group instead.".into(),
                );
            }
            let get = |name: &str, a: &str, b: &str| {
                xfrm.child(name).map(|e| (emu_attr(e, a), emu_attr(e, b)))
            };
            let (Some(off), Some(ext)) = (get("off", "x", "y"), get("ext", "cx", "cy")) else {
                continue;
            };
            let inside = get("chOff", "x", "y").unwrap_or(off);
            let size = get("chExt", "cx", "cy").unwrap_or(ext);
            let ratio = |a: f32, b: f32| if b > 0.0 { a / b } else { 1.0 };
            let (sx, sy) = (ratio(size.0, ext.0), ratio(size.1, ext.1));
            rect = Rect::new(
                inside.0 + (rect.x - off.0) * sx,
                inside.1 + (rect.y - off.1) * sy,
                rect.w * sx,
                rect.h * sy,
            );
        }
        Ok(rect)
    }

    /// Moves or sizes a shape. Values left out stay as drawn.
    pub(super) fn resize(
        &mut self,
        part: &str,
        id: &str,
        x: Option<f32>,
        y: Option<f32>,
        width: Option<f32>,
        height: Option<f32>,
    ) -> Result<(), String> {
        self.before_move(part)?;
        let now = self.drawn(part, id)?;
        let rect = Rect::new(
            x.unwrap_or(now.rect.x),
            y.unwrap_or(now.rect.y),
            width.unwrap_or(now.rect.w),
            height.unwrap_or(now.rect.h),
        );
        let own = self.within_groups(part, id, rect)?;
        let grid = now.grid.clone();
        self.change(part, id, |shape| {
            let is_group = shape.is("grpSp");
            write_rect(xfrm_of(shape)?, own, is_group);
            if let (Some((columns, rows)), Some(table)) =
                (&grid, shape.path_mut(&["graphic", "graphicData", "tbl"]))
            {
                super::tables::scale(
                    table,
                    (columns, width.map(|w| w / now.rect.w.max(1.0))),
                    (rows, height.map(|h| h / now.rect.h.max(1.0))),
                );
            }
            Ok(())
        })
    }

    pub(super) fn set_position(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (part, id) = self.shape(args)?;
        let (x, y) = (args.number("x")?, args.number("y")?);
        let (width, height) = (args.size("width")?, args.size("height")?);
        let rotation = args.number("rotation")?;
        let flips = [args.flag("flip_horizontal")?, args.flag("flip_vertical")?];
        let moves = x.is_some() || y.is_some() || width.is_some() || height.is_some();
        if !moves && rotation.is_none() && flips.iter().all(Option::is_none) {
            return Err("Give at least one of x, y, width, height, or rotation.".into());
        }
        // Rotation needs a position to turn around, which a placeholder may only inherit.
        self.resize(&part, &id, x, y, width, height)?;
        self.change(&part, &id, |shape| {
            let xfrm = xfrm_of(shape)?;
            if let Some(rotation) = rotation {
                turn(xfrm, rotation);
            }
            flip(xfrm, flips);
            Ok(())
        })?;
        if width.is_some() || height.is_some() {
            self.refit.insert((part.clone(), id.clone()));
        }
        self.placed(&part, &id)
    }

    /// Adds a finished shape, then its text, name, and ref.
    fn add_named(&mut self, part: &str, source: &str, args: &Args<'_>) -> Result<String, String> {
        let mut shape = snippet(source)?;
        if let Some(name) = args.text("name")? {
            properties_of(&mut shape)?.set("name", name);
        }
        if let Some(text) = args.text("alt_text")? {
            properties_of(&mut shape)?.set("descr", text);
        }
        let id = self.add(part, shape)?;
        self.remember(args, Named::Shape(part.to_owned(), id.clone()))?;
        Ok(id)
    }

    pub(super) fn add_text_box(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (_, slide) = self.slide(args)?;
        let at = placement(args)?;
        let rect = Rect::new(at.x, at.y, at.width, at.height.unwrap_or(30.0));
        let id = self.free_id(&slide.part)?;
        let fit = if at.height.is_some() {
            ""
        } else {
            "<a:spAutoFit/>"
        };
        let source = format!(
            r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="Text {id}"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr>{}<a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:noFill/></p:spPr><p:txBody><a:bodyPr wrap="square" rtlCol="0">{fit}</a:bodyPr><a:lstStyle/><a:p/></p:txBody></p:sp>"#,
            frame(rect)
        );
        let id = self.add_named(&slide.part, &source, args)?;
        self.fill_new(&slide.part, &id, args, true)?;
        self.placed(&slide.part, &id)
    }

    /// Text and paint for a shape that was just added.
    fn fill_new(
        &mut self,
        part: &str,
        id: &str,
        args: &Args<'_>,
        needs_text: bool,
    ) -> Result<(), String> {
        self.paint(part, id, args)?;
        let value = if needs_text {
            Some(args.need("text")?)
        } else {
            args.get("text")
        };
        let settings = BoxFormat::read(args)?;
        if let Some(value) = value {
            let text = self.read_words(part, value, args)?;
            self.change(part, id, |shape| {
                let body = body_of(shape)?;
                write_text(body, &text);
                settings.write(body);
                Ok(())
            })?;
        } else {
            // Read them anyway so that a typing mistake is reported.
            RunFormat::read(args)?;
            ParagraphFormat::read(args)?;
        }
        self.refit.insert((part.to_owned(), id.to_owned()));
        Ok(())
    }

    pub(super) fn add_shape(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (_, slide) = self.slide(args)?;
        let kind = preset_name(args.text("geometry")?.unwrap_or("rect"))?;
        let at = placement(args)?;
        let height = at.height.ok_or("'height' is required (in points).")?;
        let id = self.free_id(&slide.part)?;
        // Text on an unfilled shape needs the page's text color, not the one for dark fills.
        let unfilled = args.get("fill").and_then(Value::as_str) == Some("none");
        let text = if unfilled { "tx1" } else { "lt1" };
        let source = format!(
            r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="Shape {id}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr>{}<a:prstGeom prst="{kind}"><a:avLst/></a:prstGeom><a:solidFill><a:schemeClr val="accent1"/></a:solidFill><a:ln><a:noFill/></a:ln></p:spPr><p:style><a:lnRef idx="1"><a:schemeClr val="accent1"/></a:lnRef><a:fillRef idx="1"><a:schemeClr val="accent1"/></a:fillRef><a:effectRef idx="0"><a:schemeClr val="accent1"/></a:effectRef><a:fontRef idx="minor"><a:schemeClr val="{text}"/></a:fontRef></p:style><p:txBody><a:bodyPr rtlCol="0" anchor="ctr"/><a:lstStyle/><a:p><a:pPr algn="ctr"/></a:p></p:txBody></p:sp>"#,
            frame(Rect::new(at.x, at.y, at.width, height))
        );
        let id = self.add_named(&slide.part, &source, args)?;
        self.fill_new(&slide.part, &id, args, false)?;
        if args.get("color").is_none() {
            self.use_dark_text(&slide.part, &id)?;
        }
        self.placed(&slide.part, &id)
    }

    /// Light text on a light fill cannot be read, so such a shape gets the page's text color.
    fn use_dark_text(&mut self, part: &str, id: &str) -> Result<(), String> {
        let own = self.drawn(part, id)?;
        let (Some(fill), Some(color)) = (own.fill, own.text.and_then(|t| t.color)) else {
            return Ok(());
        };
        if contrast(fill, color) >= 3.0 {
            return Ok(());
        }
        self.change(part, id, |shape| {
            let color = shape
                .path_mut(&["style", "fontRef"])
                .and_then(|e| e.child_mut("schemeClr"));
            if let Some(color) = color {
                color.set("val", "tx1");
            }
            Ok(())
        })?;
        // On a dark page the text color is light as well.
        let turned = self.drawn(part, id)?.text.and_then(|t| t.color);
        if turned.is_none_or(|now| contrast(fill, now) < contrast(fill, color)) {
            self.change(part, id, |shape| {
                let color = shape
                    .path_mut(&["style", "fontRef"])
                    .and_then(|e| e.child_mut("schemeClr"));
                if let Some(color) = color {
                    color.set("val", "lt1");
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    pub(super) fn add_line(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (_, slide) = self.slide(args)?;
        let style = args
            .choice("style", &["straight", "elbow", "curved"])?
            .unwrap_or("straight");
        let ends = [("from_shape", "x1", "y1"), ("to_shape", "x2", "y2")];
        let mut boxes = [None, None];
        for (slot, (key, ..)) in boxes.iter_mut().zip(&ends) {
            if let Some(value) = args.get(key) {
                let (part, id) = self.shape_at(args, value)?;
                if part != slide.part {
                    return Err(format!("'{key}' is on another slide."));
                }
                *slot = Some(self.drawn(&part, &id)?);
            }
        }
        let mut points = [(0.0, 0.0); 2];
        let mut sites = [None, None];
        let middle = |r: Rect| (r.x + r.w / 2.0, r.y + r.h / 2.0);
        for i in 0..2 {
            let (key, x, y) = ends[i];
            let Some(own) = &boxes[i] else {
                points[i] = (
                    args.number(x)?
                        .ok_or_else(|| format!("Give '{x}' and '{y}', or '{key}'."))?,
                    args.number(y)?
                        .ok_or_else(|| format!("Give '{x}' and '{y}', or '{key}'."))?,
                );
                continue;
            };
            let r = own.bounds();
            let toward = match &boxes[1 - i] {
                Some(other) => middle(other.bounds()),
                None => (
                    args.number(ends[1 - i].1)?.unwrap_or(0.0),
                    args.number(ends[1 - i].2)?.unwrap_or(0.0),
                ),
            };
            let (cx, cy) = middle(r);
            // Leave from the side that faces the other end. Sites count from the top,
            // counterclockwise.
            let sideways =
                (toward.0 - cx).abs() * r.h.max(1.0) >= (toward.1 - cy).abs() * r.w.max(1.0);
            let (point, site) = match (sideways, toward.0 >= cx, toward.1 >= cy) {
                (true, true, _) => ((r.x + r.w, cy), 3),
                (true, false, _) => ((r.x, cy), 1),
                (false, _, true) => ((cx, r.y + r.h), 2),
                (false, _, false) => ((cx, r.y), 0),
            };
            points[i] = point;
            sites[i] = Some((own.id.clone(), site));
        }
        let [(x1, y1), (x2, y2)] = points;
        let (w, h) = ((x2 - x1).abs(), (y2 - y1).abs());
        let left = Rect::new(x1.min(x2), y1.min(y2), w, h);
        let upright = style != "straight"
            && match &sites[0] {
                Some((_, site)) => matches!(site, 0 | 2),
                None => h > w,
            };
        let (rect, turn) = if upright {
            // Bent lines leave sideways, so one that leaves downward is turned a quarter.
            let (cx, cy) = middle(left);
            let flips = match (x2 >= x1, y2 >= y1) {
                (true, true) => r#" rot="5400000" flipV="1""#,
                (false, true) => r#" rot="5400000""#,
                (true, false) => r#" rot="16200000""#,
                (false, false) => r#" rot="16200000" flipV="1""#,
            };
            (
                Rect::new(cx - h / 2.0, cy - w / 2.0, h, w),
                flips.to_owned(),
            )
        } else {
            let mut turn = String::new();
            if x2 < x1 {
                turn.push_str(r#" flipH="1""#);
            }
            if y2 < y1 {
                turn.push_str(r#" flipV="1""#);
            }
            (left, turn)
        };
        let kind = match style {
            "elbow" => "bentConnector3",
            "curved" => "curvedConnector3",
            _ => "line",
        };
        let mut glued = Vec::new();
        for site in &sites {
            glued.push(match site {
                Some((id, side)) if !id.contains('#') => {
                    connection_site(&self.peek(&slide.part, id)?, *side).map(|n| (id.clone(), n))
                }
                _ => None,
            });
        }
        let glue = |name: &str, site: &Option<(String, u8)>| match site {
            Some((id, site)) => {
                format!(r#"<a:{name} id="{}" idx="{site}"/>"#, escape(id))
            }
            _ => String::new(),
        };
        let id = self.free_id(&slide.part)?;
        let source = format!(
            r#"<p:cxnSp><p:nvCxnSpPr><p:cNvPr id="{id}" name="Line {id}"/><p:cNvCxnSpPr>{}{}</p:cNvCxnSpPr><p:nvPr/></p:nvCxnSpPr><p:spPr>{}<a:prstGeom prst="{kind}"><a:avLst/></a:prstGeom><a:ln w="19050"><a:solidFill><a:schemeClr val="tx1"/></a:solidFill></a:ln></p:spPr></p:cxnSp>"#,
            glue("stCxn", &glued[0]),
            glue("endCxn", &glued[1]),
            frame(rect).replacen("<a:xfrm>", &format!("<a:xfrm{turn}>"), 1),
        );
        let id = self.add_named(&slide.part, &source, args)?;
        let format = LineFormat::fields(args)?;
        self.change(&slide.part, &id, |shape| {
            format.write(
                shape
                    .ensure("p:spPr", &["nvCxnSpPr"])
                    .ensure("a:ln", &BEFORE_LINE),
            );
            Ok(())
        })?;
        self.placed(&slide.part, &id)
    }

    pub(super) fn add_picture(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (_, slide) = self.slide(args)?;
        let (target, size) = self.store_picture(args)?;
        let rel = self.deck.package.relate(&slide.part, "image", &target)?;
        let fit = args.choice("fit", &["contain", "cover", "stretch"])?;
        let id = self.free_id(&slide.part)?;
        let placeholder = args.get("placeholder").map(|value| match value {
            Value::Number(n) => n.to_string(),
            value => value.as_str().unwrap_or_default().to_owned(),
        });
        let (rect, role, old) = match placeholder {
            Some(name) => {
                let name = match self.names.get(&name) {
                    Some(Named::Shape(_, id)) => id.clone(),
                    _ => name,
                };
                let name = self.own_ids(&slide.part, &name)?;
                let own = self.peek(&slide.part, &name)?;
                let role = own
                    .elements()
                    .find(|e| e.is("nvSpPr"))
                    .and_then(|e| e.path(&["nvPr", "ph"]))
                    .ok_or_else(|| format!("The shape '{name}' is not a placeholder."))?
                    .to_xml();
                (self.drawn(&slide.part, &name)?.rect, role, Some(name))
            }
            None => {
                let (page_w, page_h) = self.deck.size();
                let (width, height) = (args.size("width")?, args.size("height")?);
                let ratio = size.0 / size.1;
                let (w, h) = match (width, height) {
                    (Some(w), Some(h)) => (w, h),
                    (Some(w), None) => (w, w / ratio),
                    (None, Some(h)) => (h * ratio, h),
                    (None, None) => {
                        let natural = (size.0 * 0.75, size.1 * 0.75);
                        let scale = (page_w * 0.8 / natural.0)
                            .min(page_h * 0.8 / natural.1)
                            .min(1.0);
                        (natural.0 * scale, natural.1 * scale)
                    }
                };
                let x = args.number("x")?.unwrap_or((page_w - w) / 2.0);
                let y = args.number("y")?.unwrap_or((page_h - h) / 2.0);
                (Rect::new(x, y, w, h), String::new(), None)
            }
        };
        // A placeholder is filled edge to edge. Elsewhere the whole picture shows by default.
        let fit = fit.unwrap_or(if old.is_some() { "cover" } else { "contain" });
        let mut rect = rect;
        let mut crop = String::from("<a:srcRect/>");
        match fit {
            "cover" => {
                if let Some(e) = cover(size, rect) {
                    crop = e.to_xml();
                }
            }
            "contain" => {
                let scale = (rect.w / size.0).min(rect.h / size.1);
                let (w, h) = (size.0 * scale, size.1 * scale);
                rect = Rect::new(
                    rect.x + (rect.w - w) / 2.0,
                    rect.y + (rect.h - h) / 2.0,
                    w,
                    h,
                );
            }
            _ => {}
        }
        let source = format!(
            r#"<p:pic><p:nvPicPr><p:cNvPr id="{id}" name="Picture {id}"/><p:cNvPicPr><a:picLocks noChangeAspect="1"/></p:cNvPicPr><p:nvPr>{role}</p:nvPr></p:nvPicPr><p:blipFill><a:blip r:embed="{}"/>{crop}<a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr>{}<a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:pic>"#,
            escape(&rel),
            frame(rect)
        );
        if let Some(old) = old {
            self.remove_shape(&slide.part, &old)?;
        }
        let id = self.add_named(&slide.part, &source, args)?;
        self.placed(&slide.part, &id)
    }

    pub(super) fn replace_picture(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (part, id) = self.shape(args)?;
        let old = self.peek(&part, &id)?;
        if !old.is("pic") {
            return Err("This shape is not a picture. Use add_picture.".into());
        }
        let (target, size) = self.store_picture(args)?;
        let rel = self.deck.package.relate(&part, "image", &target)?;
        let rect = self.drawn(&part, &id)?.rect;
        self.change(&part, &id, |shape| {
            let fill = shape
                .child_mut("blipFill")
                .ok_or("The picture has no image.")?;
            let blip = fill.ensure("a:blip", &[]);
            blip.attrs.retain(|(key, _)| !key.ends_with(":link"));
            blip.set("r:embed", rel.clone());
            // An SVG version of the old picture would be shown instead of the new one.
            blip.remove("extLst");
            fill.remove("srcRect");
            if let Some(crop) = cover(size, rect) {
                fill.insert_after(&["blip"], crop);
            }
            Ok(())
        })?;
        self.drop_links(&part, &old)?;
        self.placed(&part, &id)
    }

    pub(super) fn order_shape(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (part, id) = self.shape(args)?;
        let to = args
            .choice("to", &["front", "back", "forward", "backward"])?
            .ok_or("'to' is required.")?;
        let id = self.own_ids(&part, &id)?;
        let mut path = self.path_of(&part, &id)?;
        let tree = self.tree(&part)?;
        // Move the whole block when the shape has a version for older programs.
        if path.len() >= 2 {
            let outer = &path[..path.len() - 2];
            let is_block = at_mut(tree, &path[..path.len() - 1])
                .is_some_and(|e| matches!(e.local(), "Choice" | "Fallback"));
            if is_block {
                path.truncate(outer.len() + 1);
            }
        }
        let (own, parents) = path.split_last().ok_or("There is no such shape.")?;
        let parent = at_mut(tree, parents).ok_or("There is no such shape.")?;
        let is_shape = |n: &Node| {
            element_at(n).is_some_and(|e| {
                matches!(
                    e.local(),
                    "sp" | "pic"
                        | "cxnSp"
                        | "grpSp"
                        | "graphicFrame"
                        | "AlternateContent"
                        | "contentPart"
                )
            })
        };
        let spots: Vec<usize> = (0..parent.children.len())
            .filter(|i| is_shape(&parent.children[*i]))
            .collect();
        let rank = spots.iter().position(|i| i == own).unwrap_or(0);
        let last = spots.len() - 1;
        let target = match to {
            "front" => last,
            "back" => 0,
            "forward" => (rank + 1).min(last),
            _ => rank.saturating_sub(1),
        };
        let node = parent.children.remove(*own);
        parent.children.insert(spots[target], node);
        Ok(json!({
            "slide": self.slide_id(&part), "shape": id, "position": target + 1, "of": last + 1,
        }))
    }

    pub(super) fn duplicate_shape(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (part, id) = self.shape(args)?;
        let now = self.drawn(&part, &id)?;
        let mut copy = self.peek(&part, &id)?;
        if copy.find("chart").is_some() {
            self.copy_charts(&part, &mut copy)?;
        }
        let mut next = self.free_id(&part)?;
        let mut ids = HashMap::new();
        // A second title or body would fight over the same place in the layout.
        let chain = self.deck.chain(&part)?;
        copy.walk_mut(&mut |e| {
            self.detach(&chain, e);
            if e.is("cNvPr") {
                let old = e.attr("id").unwrap_or_default().to_owned();
                ids.entry(old).or_insert_with(|| next.to_string());
                e.set("id", next.to_string());
                next += 1;
            }
        });
        // Lines connect the copies they were copied with, not the shapes left behind.
        copy.walk_mut(&mut |e| {
            if e.is("cNvCxnSpPr") {
                e.children.retain_mut(|n| match n {
                    Node::Element(c) if matches!(c.local(), "stCxn" | "endCxn") => {
                        let new = c.attr("id").and_then(|id| ids.get(id)).cloned();
                        new.map(|new| c.set("id", new)).is_some()
                    }
                    _ => true,
                });
            }
        });
        let new = self.add(&part, copy)?;
        self.remember(args, Named::Shape(part.clone(), new.clone()))?;
        let x = args.number("x")?.unwrap_or(now.rect.x + 12.0);
        let y = args.number("y")?.unwrap_or(now.rect.y + 12.0);
        self.change(&part, &new, |shape| {
            let is_group = shape.is("grpSp");
            let xfrm = xfrm_of(shape)?;
            write_rect(xfrm, Rect::new(x, y, now.rect.w, now.rect.h), is_group);
            // The copy is outside the groups the shape is in, so it takes over their turn.
            if now.parent.is_some() {
                turn(xfrm, now.rotation);
                flip(xfrm, [Some(now.flip.0), Some(now.flip.1)]);
            }
            Ok(())
        })?;
        self.placed(&part, &new)
    }

    /// Takes a shape off its slide with its links and animations.
    pub fn remove_shape(&mut self, part: &str, id: &str) -> Result<(), String> {
        let id = &self.own_ids(part, id)?;
        let mut path = self.path_of(part, id)?;
        let tree = self.tree(part)?;
        let in_block = path.len() >= 2
            && at_mut(tree, &path[..path.len() - 1])
                .is_some_and(|e| matches!(e.local(), "Choice" | "Fallback"));
        if in_block {
            path.truncate(path.len() - 2);
        }
        let (own, parents) = path.split_last().ok_or("There is no such shape.")?;
        let parent = at_mut(tree, parents).ok_or("There is no such shape.")?;
        let Node::Element(removed) = parent.children.remove(*own) else {
            return Err("There is no such shape.".into());
        };
        let mut gone = Vec::new();
        removed.walk(&mut |e| {
            if e.is("cNvPr") {
                gone.extend(e.attr("id").map(str::to_owned));
            }
        });
        let root = self.root(part)?;
        // Another shape may share the number.
        let mut left = Vec::new();
        root.walk(&mut |e| {
            if e.is("cNvPr") {
                left.extend(e.attr("id").map(str::to_owned));
            }
        });
        gone.retain(|id| !left.contains(id));
        root.walk_mut(&mut |e| {
            if e.is("cNvCxnSpPr") {
                e.children.retain(|n| {
                    !element_at(n).is_some_and(|c| {
                        matches!(c.local(), "stCxn" | "endCxn")
                            && c.attr("id").is_some_and(|id| gone.iter().any(|g| g == id))
                    })
                });
            }
        });
        if let Some(timing) = root.child_mut("timing") {
            super::pages::drop_animations(timing, &gone);
            let has_steps = timing.find("mainSeq").is_some() || {
                let mut any = false;
                timing.walk(&mut |e| any |= e.is("spTgt"));
                any
            };
            if !has_steps {
                root.remove("timing");
            }
        }
        self.drop_links(part, &removed)
    }

    pub(super) fn delete_shape(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let mut found = Vec::new();
        match args.list("shapes")? {
            Some(list) => {
                for value in list {
                    found.push(self.shape_at(args, value)?);
                }
            }
            None => found.push(self.shape(args)?),
        }
        for (part, id) in &found {
            // Deleting a group already took the shapes inside it.
            if self.path_of(part, &self.id_now(part, id)).is_ok() {
                self.remove_shape(part, id)?;
            }
        }
        let part = &found.first().ok_or("'shapes' is empty.")?.0;
        let ids: Vec<&String> = found.iter().map(|(_, id)| id).collect();
        Ok(json!({ "slide": self.slide_id(part), "deleted": ids }))
    }

    pub(super) fn set_alt_text(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (part, id) = self.shape(args)?;
        let text = args.text("text")?;
        let name = args.text("name")?;
        if text.is_none() && name.is_none() {
            return Err("Give 'text' (what the shape shows) or 'name'.".into());
        }
        self.change(&part, &id, |shape| {
            let properties = properties_of(shape)?;
            if let Some(text) = text {
                properties.set("descr", text);
            }
            if let Some(name) = name {
                properties.set("name", name);
            }
            Ok(())
        })?;
        Ok(json!({ "slide": self.slide_id(&part), "shape": id }))
    }

    /// The first empty placeholder of a kind on a slide.
    pub(super) fn empty_placeholder(&self, part: &str, kinds: &[&str]) -> Option<String> {
        self.boxes(part).ok()?.into_iter().find_map(|s| {
            let own: &Placeholder = s.placeholder.as_ref()?;
            let empty = s.text.as_ref().is_none_or(|t| t.is_empty);
            (kinds.contains(&own.kind.as_str()) && empty && s.kind != "picture").then_some(s.id)
        })
    }
}

/// The file type of a picture PowerPoint can show.
fn picture_type(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    let types: [(&[u8], _); 8] = [
        (b"\x89PNG", ("png", "image/png")),
        (b"\xff\xd8", ("jpeg", "image/jpeg")),
        (b"GIF8", ("gif", "image/gif")),
        (b"BM", ("bmp", "image/bmp")),
        (b"II*\0", ("tiff", "image/tiff")),
        (b"MM\0*", ("tiff", "image/tiff")),
        (b"\x01\0\0\0", ("emf", "image/x-emf")),
        (b"\xd7\xcd\xc6\x9a", ("wmf", "image/x-wmf")),
    ];
    types
        .into_iter()
        .find(|(head, _)| bytes.starts_with(head))
        .map(|(_, kind)| kind)
}

/// PowerPoint's name for a shape.
pub fn preset_name(name: &str) -> Result<&str, String> {
    let own = SHAPE_NAMES
        .iter()
        .find(|(word, _)| *word == name)
        .map_or(name, |(_, own)| own);
    if is_preset(own) {
        Ok(own)
    } else {
        Err(format!(
            "There is no shape '{name}'. Use one of: {}.",
            preset_names().join(", ")
        ))
    }
}

/// How a line or outline looks. Fields left out stay as they are.
pub struct LineFormat {
    none: bool,
    color: Option<Element>,
    width: Option<f32>,
    dash: Option<&'static str>,
    start: Option<&'static str>,
    end: Option<&'static str>,
}

fn arrow(args: &Args<'_>, key: &str) -> Result<Option<&'static str>, String> {
    let words = ["none", "triangle", "arrow", "stealth", "diamond", "oval"];
    Ok(args.choice(key, &words)?.map(|own| {
        words
            .into_iter()
            .find(|word| *word == own)
            .unwrap_or("none")
    }))
}

impl LineFormat {
    /// Reads `line`: "none", a color, or an object.
    pub fn read(value: &Value) -> Result<Self, String> {
        match value {
            Value::String(text) => Ok(Self {
                none: text == "none",
                color: (text != "none")
                    .then(|| super::color_element(text))
                    .transpose()?,
                width: None,
                dash: None,
                start: None,
                end: None,
            }),
            value => {
                let args = Args::of(value, "'line'")?;
                let out = Self::fields(&args)?;
                args.finish()?;
                Ok(out)
            }
        }
    }

    fn fields(args: &Args<'_>) -> Result<Self, String> {
        let words: Vec<&str> = DASHES.iter().map(|d| d.0).collect();
        let dash = args.choice("dash", &words)?;
        // A line operation keeps 'width' for its own thickness; it has no box to size.
        let width = args.size("thickness")?;
        Ok(Self {
            none: false,
            color: args.color("color")?,
            width,
            dash: dash.and_then(|own| DASHES.iter().find(|d| d.0 == own).map(|d| d.1)),
            start: arrow(args, "start_arrow")?,
            end: arrow(args, "end_arrow")?,
        })
    }

    pub fn write(&self, ln: &mut Element) {
        const FILL: [&str; 4] = ["noFill", "solidFill", "gradFill", "pattFill"];
        const DASH: [&str; 6] = [
            "noFill",
            "solidFill",
            "gradFill",
            "pattFill",
            "prstDash",
            "custDash",
        ];
        const HEAD: [&str; 9] = [
            "noFill",
            "solidFill",
            "gradFill",
            "pattFill",
            "prstDash",
            "custDash",
            "round",
            "bevel",
            "miter",
        ];
        const TAIL: [&str; 10] = [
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
        ];
        if self.none {
            ln.remove_any(&FILL);
            ln.insert_after(&[], Element::new("a:noFill"));
            return;
        }
        if let Some(color) = &self.color {
            ln.remove_any(&FILL);
            let mut fill = Element::new("a:solidFill");
            fill.push(color.clone());
            ln.insert_after(&[], fill);
        }
        if let Some(width) = self.width {
            ln.set("w", to_emu(width));
        }
        if let Some(dash) = self.dash {
            ln.remove_any(&["prstDash", "custDash"]);
            ln.insert_after(
                &DASH[..4],
                Element::new("a:prstDash").with(&[("val", dash)]),
            );
        }
        for (name, before, kind) in [
            ("headEnd", &HEAD[..], self.start),
            ("tailEnd", &TAIL[..], self.end),
        ] {
            if let Some(kind) = kind {
                ln.remove(name);
                ln.insert_after(
                    before,
                    Element::new(&format!("a:{name}")).with(&[("type", kind)]),
                );
            }
        }
    }
}
