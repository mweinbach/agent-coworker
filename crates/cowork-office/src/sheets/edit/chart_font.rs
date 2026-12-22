//! The letters of a part of a chart.

use serde::Deserialize;

use super::chart::solid;
use super::chart_look::FILLS;
use super::drawings::fitting;
use super::element;
use super::objects::required_color;
use crate::sheets::xml::Element;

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

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct FontChange {
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    size: Option<f64>,
    color: Option<String>,
    font: Option<String>,
}

impl FontChange {
    fn apply(&self, letters: &mut Element, root: &Element) -> Result<(), String> {
        if let Some(size) = self.size {
            if !(1.0..=4000.0).contains(&size) {
                return Err("A font size is between 1 and 4000.".into());
            }
            letters.set_attr("sz", &format!("{:.0}", size * 100.0));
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
            letters.retain_elements(|e| !FILLS.contains(&e.local()));
            if color != "none" {
                let fill = solid(&required_color(color)?[2..]);
                letters.insert_ordered(fitting(fill, root), LETTERS);
            }
        }
        if let Some(font) = &self.font {
            for name in ["latin", "ea", "cs"] {
                letters.remove_all(name);
            }
            let font = element("a:", "latin").with("typeface", font.trim());
            letters.insert_ordered(fitting(font, root), LETTERS);
        }
        Ok(())
    }
}

/// Changes the font and the direction of the text in a part. A typed text has them at its letters,
/// and everything else in settings next to it.
pub fn change(
    holder: &mut Element,
    order: &[&str],
    font: Option<FontChange>,
    rotation: Option<i32>,
    root: &Element,
) -> Result<(), String> {
    if font.is_none() && rotation.is_none() {
        return Ok(());
    }
    if rotation.is_some_and(|r| !(-90..=90).contains(&r)) {
        return Err("\"rotation\" is between -90 and 90 degrees.".into());
    }
    let is_typed = holder
        .child("tx")
        .is_some_and(|tx| tx.child("rich").is_some());
    if !is_typed && holder.child("txPr").is_none() {
        let settings = element("c:", "txPr")
            .with_child(element("a:", "bodyPr"))
            .with_child(element("a:", "lstStyle"))
            .with_child(
                element("a:", "p")
                    .with_child(element("a:", "pPr").with_child(element("a:", "defRPr")))
                    .with_child(element("a:", "endParaRPr").with("lang", "en-US")),
            );
        holder.insert_ordered(fitting(settings, root), order);
    }
    let text = if is_typed {
        holder.child_mut("tx").and_then(|tx| tx.child_mut("rich"))
    } else {
        holder.child_mut("txPr")
    };
    let text = text.ok_or("This part of the chart has no text.")?;
    if let Some(rotation) = rotation {
        let settings = text.ensure_ordered("bodyPr", &["bodyPr", "lstStyle", "p"]);
        settings.set_attr("rot", &(-rotation * 60_000).to_string());
        settings.set_attr("vert", "horz");
    }
    let Some(font) = font else { return Ok(()) };
    let mut failed = None;
    let kinds: &[&str] = if is_typed {
        &["rPr", "defRPr"]
    } else {
        &["defRPr"]
    };
    text.walk_mut(&mut |e| {
        if is_typed && e.local() == "r" && e.child("rPr").is_none() {
            e.ensure_ordered("rPr", &["rPr", "t"]);
        }
        if kinds.contains(&e.local())
            && let Err(error) = font.apply(e, root)
        {
            failed = Some(error);
        }
    });
    failed.map_or(Ok(()), Err)
}
