//! Fills, lines, and shadows.

use std::fmt::Write as _;

use super::geometry::{is_open, turn};
use super::props::{Color, Look, Tone, fixed, id, stops};

const WHITE: Color = Color::Rgb([0xff; 3]);
const BLACK: Color = Color::Rgb([0; 3]);
const GRAY: Color = Color::Rgb([0x80; 3]);
/// The shape that holds a picture.
const PICTURE: u16 = 75;
const FILL: std::ops::RangeInclusive<u16> = 0x180..=0x1bf;
const LINE: std::ops::RangeInclusive<u16> = 0x1c0..=0x1ff;
const SHADOW: std::ops::RangeInclusive<u16> = 0x200..=0x23f;

/// Where the pictures and patterns that fill shapes come from.
pub trait Pictures {
    /// Links the part `owner` to the picture that fills a shape, and returns the link's id.
    fn fill_picture(&self, owner: &str, look: &Look<'_, '_>) -> Option<String>;

    /// The name of a two-color pattern, when the file uses one of the usual ones.
    fn pattern_name(&self, look: &Look<'_, '_>) -> Option<&'static str>;
}

pub enum Fill {
    Xml(String),
    /// The shape shows the slide's background.
    Background,
}

pub fn fill(book: &dyn Pictures, part: &str, look: &Look<'_, '_>, kind: u16) -> Fill {
    let is_filled = match kind {
        PICTURE => look.flag_of_picture(id::FILL_FLAGS, 4).unwrap_or(false),
        _ => look
            .flag(id::FILL_FLAGS, 4)
            .unwrap_or_else(|| !is_open(kind)),
    };
    if !is_filled || matches!(kind, 20 | 32..=40) {
        return Fill::Xml("<a:noFill/>".into());
    }
    let front = || Tone::read(look, id::FILL_COLOR, WHITE);
    let opacity = look.get(id::FILL_OPACITY);
    let xml = match look.get(id::FILL_KIND).unwrap_or(0) {
        1 => pattern(book, part, look),
        2 => picture(book, part, look, opacity).map(|blip| {
            format!(r#"<a:blipFill dpi="0" rotWithShape="1">{blip}<a:srcRect/><a:tile tx="0" ty="0" sx="100000" sy="100000" flip="none" algn="tl"/></a:blipFill>"#)
        }),
        3 => picture(book, part, look, opacity).map(|blip| {
            format!(r#"<a:blipFill dpi="0" rotWithShape="1">{blip}<a:srcRect/><a:stretch><a:fillRect/></a:stretch></a:blipFill>"#)
        }),
        4..=8 => Some(gradient(look)),
        9 => return Fill::Background,
        _ => None,
    };
    Fill::Xml(xml.unwrap_or_else(|| front().solid(opacity)))
}

fn picture(
    book: &dyn Pictures,
    part: &str,
    look: &Look<'_, '_>,
    opacity: Option<u32>,
) -> Option<String> {
    let rel = book.fill_picture(part, look)?;
    let alpha = match opacity.filter(|o| *o < 0x1_0000) {
        Some(share) => format!(
            r#"<a:alphaModFix amt="{}"/>"#,
            u64::from(share) * 100_000 / 0x1_0000
        ),
        None => String::new(),
    };
    Some(format!(r#"<a:blip r:embed="{rel}">{alpha}</a:blip>"#))
}

fn pattern(book: &dyn Pictures, part: &str, look: &Look<'_, '_>) -> Option<String> {
    let front = Tone::read(look, id::FILL_COLOR, WHITE);
    let back = Tone::read(look, id::FILL_BACK, WHITE);
    if let Some(name) = book.pattern_name(look) {
        return Some(format!(
            r#"<a:pattFill prst="{name}"><a:fgClr>{}</a:fgClr><a:bgClr>{}</a:bgClr></a:pattFill>"#,
            front.to_xml(None),
            back.to_xml(None)
        ));
    }
    // A pattern of someone's own: its picture, in the two colors.
    let rel = book.fill_picture(part, look)?;
    Some(format!(
        r#"<a:blipFill dpi="0" rotWithShape="1"><a:blip r:embed="{rel}"><a:duotone>{}{}</a:duotone></a:blip><a:srcRect/><a:tile tx="0" ty="0" sx="100000" sy="100000" flip="none" algn="tl"/></a:blipFill>"#,
        front.to_xml(None),
        back.to_xml(None)
    ))
}

fn gradient(look: &Look<'_, '_>) -> String {
    let front = Tone::read(look, id::FILL_COLOR, WHITE);
    let back = Tone::read(look, id::FILL_BACK, WHITE);
    let (front_opacity, back_opacity) = (
        look.get(id::FILL_OPACITY).unwrap_or(0x1_0000),
        look.get(id::FILL_BACK_OPACITY).unwrap_or(0x1_0000),
    );
    let opacity = |at: f64| {
        let share = f64::from(front_opacity) * (1.0 - at) + f64::from(back_opacity) * at;
        Some(share as u32)
    };
    // Colors from the shape's own color, at 0, to the other one, at 1.
    let mut colors: Vec<(f64, String)> = look
        .data(id::FILL_COLORS)
        .map(stops)
        .unwrap_or_default()
        .into_iter()
        .map(|(color, at)| (at, Tone::of(look, color, WHITE, 0).to_xml(opacity(at))))
        .collect();
    if colors.len() < 2 {
        colors = vec![
            (0.0, front.to_xml(opacity(0.0))),
            (1.0, back.to_xml(opacity(1.0))),
        ];
    }
    colors.sort_by(|a, b| a.0.total_cmp(&b.0));

    // The focus is where the colors turn around.
    let focus = f64::from(look.int(id::FILL_FOCUS).unwrap_or(0).clamp(-100, 100)) / 100.0;
    let (middle, is_rising) = if focus < 0.0 {
        (-focus, false)
    } else {
        (1.0 - focus, true)
    };
    let mut places: Vec<(f64, &str)> = Vec::new();
    for (at, color) in &colors {
        let share = if is_rising { *at } else { 1.0 - at };
        places.push((middle * share, color));
        places.push((1.0 - (1.0 - middle) * share, color));
    }
    if middle >= 1.0 {
        places = colors
            .iter()
            .map(|(at, c)| (if is_rising { *at } else { 1.0 - at }, c.as_str()))
            .collect();
    } else if middle <= 0.0 {
        places = colors
            .iter()
            .map(|(at, c)| (if is_rising { 1.0 - at } else { *at }, c.as_str()))
            .collect();
    }

    let is_path = matches!(look.get(id::FILL_KIND), Some(5 | 6));
    if is_path {
        // The old format counts from the edge inwards.
        places.iter_mut().for_each(|p| p.0 = 1.0 - p.0);
    }
    places.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out = String::from(r#"<a:gradFill rotWithShape="1"><a:gsLst>"#);
    for (at, color) in places {
        let _ = write!(out, r#"<a:gs pos="{:.0}">{color}</a:gs>"#, at * 100_000.0);
    }
    out.push_str("</a:gsLst>");
    if is_path {
        let share = |id: u16| {
            let value = look.get(id).map_or(0.0, fixed);
            (value.clamp(0.0, 1.0) * 100_000.0).round() as i64
        };
        let _ = write!(
            out,
            r#"<a:path path="{}"><a:fillToRect l="{}" t="{}" r="{}" b="{}"/></a:path>"#,
            if look.get(id::FILL_KIND) == Some(6) {
                "shape"
            } else {
                "rect"
            },
            share(id::FILL_TO_LEFT),
            share(id::FILL_TO_TOP),
            100_000 - share(id::FILL_TO_RIGHT),
            100_000 - share(id::FILL_TO_BOTTOM),
        );
    } else {
        // Colors run upwards at first. Angles turn that against the clock.
        let angle = look.get(id::FILL_ANGLE).map_or(0.0, fixed);
        let _ = write!(out, r#"<a:lin ang="{}" scaled="1"/>"#, turn(270.0 - angle));
    }
    out.push_str("</a:gradFill>");
    out
}

pub fn line(look: &Look<'_, '_>, kind: u16) -> String {
    let is_drawn = match kind {
        PICTURE => look.flag_of_picture(id::LINE_FLAGS, 3).unwrap_or(false),
        _ => look.flag(id::LINE_FLAGS, 3).unwrap_or(true),
    };
    if !is_drawn {
        return "<a:ln><a:noFill/></a:ln>".into();
    }
    let width = look.get(id::LINE_WIDTH).unwrap_or(9_525).min(20_116_800);
    let style = match look.get(id::LINE_STYLE).unwrap_or(0) {
        1 => "dbl",
        2 => "thickThin",
        3 => "thinThick",
        4 => "tri",
        _ => "sng",
    };
    let cap = match look.get(id::LINE_CAP).unwrap_or(2) {
        0 => "rnd",
        1 => "sq",
        _ => "flat",
    };
    let color = Tone::read(look, id::LINE_COLOR, BLACK).solid(look.get(id::LINE_OPACITY));
    let dash = match look.get(id::LINE_DASH).unwrap_or(0) {
        1 => "sysDash",
        2 => "sysDot",
        3 => "sysDashDot",
        4 => "sysDashDotDot",
        5 => "dot",
        6 => "dash",
        7 => "lgDash",
        8 => "dashDot",
        9 => "lgDashDot",
        10 => "lgDashDotDot",
        _ => "solid",
    };
    let join = match look.get(id::LINE_JOIN).unwrap_or(2) {
        0 => "<a:bevel/>",
        1 => r#"<a:miter lim="800000"/>"#,
        _ => "<a:round/>",
    };
    let mut out = format!(
        r#"<a:ln w="{width}" cap="{cap}" cmpd="{style}">{color}<a:prstDash val="{dash}"/>{join}"#
    );
    for (name, at) in [("headEnd", 0), ("tailEnd", 1)] {
        let shape = match look.get(id::LINE_START + at).unwrap_or(0) {
            1 => "triangle",
            2 => "stealth",
            3 => "diamond",
            4 => "oval",
            5 => "arrow",
            _ => continue,
        };
        let size = |id: u16| ["sm", "med", "lg"][look.get(id).unwrap_or(1).min(2) as usize];
        let _ = write!(
            out,
            r#"<a:{name} type="{shape}" w="{}" len="{}"/>"#,
            size(id::LINE_START + 2 + at * 2),
            size(id::LINE_START + 3 + at * 2)
        );
    }
    out.push_str("</a:ln>");
    out
}

/// The effect list of a shape with a shadow.
pub fn shadow(look: &Look<'_, '_>) -> Option<String> {
    if look.flag(id::SHADOW_FLAGS, 1) != Some(true) {
        return None;
    }
    let side = |id: u16| f64::from(look.int(id).unwrap_or(25_400));
    let (x, y) = (side(id::SHADOW_X), side(id::SHADOW_Y));
    let color = Tone::read(look, id::SHADOW_COLOR, GRAY).to_xml(look.get(id::SHADOW_OPACITY));
    Some(format!(
        r#"<a:effectLst><a:outerShdw blurRad="{}" dist="{:.0}" dir="{:.0}" algn="ctr" rotWithShape="0">{color}</a:outerShdw></a:effectLst>"#,
        look.get(id::SHADOW_BLUR).unwrap_or(0).min(12_700_000),
        x.hypot(y).min(27_273_042.0),
        y.atan2(x).to_degrees().rem_euclid(360.0) * 60_000.0
    ))
}

/// The fill, line, and shadow of a shape. One that `inherits` only says what it changes.
pub struct Surface {
    pub xml: String,
    pub shows_background: bool,
}

pub fn surface(
    book: &dyn Pictures,
    part: &str,
    look: &Look<'_, '_>,
    kind: u16,
    inherits: bool,
) -> Surface {
    let own = look.own();
    let mut out = Surface {
        xml: String::new(),
        shows_background: false,
    };
    if !inherits || own.has_any(FILL) {
        match fill(book, part, look, kind) {
            Fill::Xml(xml) => out.xml.push_str(&xml),
            Fill::Background => out.shows_background = true,
        }
    }
    if !inherits || own.has_any(LINE) {
        out.xml.push_str(&line(look, kind));
    }
    if !inherits || own.has_any(SHADOW) {
        match shadow(look) {
            Some(xml) => out.xml.push_str(&xml),
            // Only a shape that would inherit a shadow has to say that it has none.
            None if inherits => out.xml.push_str("<a:effectLst/>"),
            None => {}
        }
    }
    out
}

/// The element with the picture that a shape shows, cut and changed the way the shape says. `rel` is
/// the link to the picture, and `prefix` the one for the elements of the drawing.
pub fn picture_fill(look: &Look<'_, '_>, rel: &str, prefix: &str) -> String {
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
        let share = look.get(id).map_or(0.0, fixed);
        (share.clamp(-10.0, 10.0) * 100_000.0).round() as i64
    };
    let mut edges = [id::CROP_LEFT, id::CROP_TOP, id::CROP_RIGHT, id::CROP_BOTTOM].map(edge);
    // Cutting off everything is a mistake of the program that wrote the file.
    if edges[0] + edges[2] >= 100_000 || edges[1] + edges[3] >= 100_000 {
        edges = [0; 4];
    }
    let [left, top, right, bottom] = edges;
    format!(
        r#"<{prefix}:blipFill><a:blip r:embed="{rel}">{effects}</a:blip><a:srcRect l="{left}" t="{top}" r="{right}" b="{bottom}"/><a:stretch><a:fillRect/></a:stretch></{prefix}:blipFill>"#
    )
}
