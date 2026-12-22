//! Pictures, charts, and shapes on a sheet.

use super::charts::read_chart;
use super::model::{Anchor, AnchorPoint, Drawing, DrawingKind, MAX_COLS, MAX_ROWS, Sheet};
use super::package::Package;
use super::shapes::{read_setup, read_shape};
use super::slicers::Slicer;
use super::styles::Palette;
use super::xml::Element;

const EMU_PER_POINT: f64 = 12_700.0;
const MAX_DRAWINGS: usize = 2_000;

fn emu(value: Option<f64>) -> f32 {
    (value.unwrap_or(0.0) / EMU_PER_POINT).clamp(-1e6, 1e6) as f32
}

fn read_point(e: &Element) -> AnchorPoint {
    let number = |name: &str| {
        e.child(name)
            .and_then(|c| c.text().trim().parse::<f64>().ok())
    };
    let index = |name: &str, limit: u32| {
        number(name).map_or(0, |v| v.clamp(0.0, f64::from(limit - 1)) as u32)
    };
    AnchorPoint {
        row: index("row", MAX_ROWS),
        col: index("col", MAX_COLS),
        dx: emu(number("colOff")),
        dy: emu(number("rowOff")),
    }
}

pub fn read_anchor(e: &Element) -> Anchor {
    let size = e
        .child("ext")
        .map(|x| (emu(x.number("cx")), emu(x.number("cy"))));
    let from = match e.child("pos") {
        // A fixed place on the sheet counts from its first cell.
        Some(pos) => AnchorPoint {
            dx: emu(pos.number("x")),
            dy: emu(pos.number("y")),
            ..AnchorPoint::default()
        },
        None => e.child("from").map(read_point).unwrap_or_default(),
    };
    Anchor {
        from,
        to: e.child("to").map(read_point),
        size,
    }
}

fn is_hidden(content: &Element) -> bool {
    let properties = content.elements().find_map(|e| e.child("cNvPr"));
    properties.is_some_and(|p| p.flag("hidden", false))
}

/// The name of a picture, chart, or shape. Content for newer programs comes first and has it, while
/// what stands in for it can be without one.
pub fn name_of(anchor: &Element) -> String {
    let mut found = None;
    anchor.walk(&mut |e| {
        if e.local() == "cNvPr" && found.is_none() {
            found = e.attr("name");
        }
    });
    found.unwrap_or_default()
}

/// Whether an entry of a drawing is one that `read_drawings` lists.
pub fn is_shown(anchor: &Element) -> bool {
    anchor.local().ends_with("Anchor") && content_of(anchor).is_some_and(|c| !is_hidden(c))
}

/// The slicer or timeline that an entry of a drawing stands for.
pub fn slicer_name(anchor: &Element) -> Option<String> {
    let choice = anchor.path(&["AlternateContent", "Choice", "graphicFrame"]);
    let frame = choice.or_else(|| anchor.child("graphicFrame"))?;
    let data = frame.path(&["graphic", "graphicData"])?;
    let own = data.child("slicer").or_else(|| data.child("timeslicer"))?;
    own.attr("name").map(super::read_cells::unescape_text)
}

/// Newer kinds of content come with a picture of themselves for older programs.
fn content_of(anchor: &Element) -> Option<&Element> {
    anchor.elements().find_map(|e| match e.local() {
        "AlternateContent" => e
            .path(&["Fallback"])
            .and_then(|f| f.elements().next())
            .or_else(|| e.path(&["Choice"])?.elements().next()),
        "pic" | "graphicFrame" | "sp" | "grpSp" | "cxnSp" => Some(e),
        _ => None,
    })
}

pub fn read_drawings(
    package: &mut Package<'_>,
    part: &str,
    palette: &Palette,
    sheet: &mut Sheet,
) -> Result<(), String> {
    let Some(doc) = package.document(part)? else {
        return Ok(());
    };
    let links = package.relationships(part)?;
    let target = |id: Option<String>| {
        links
            .iter()
            .find(|r| Some(&r.id) == id.as_ref() && !r.external)
            .map(|r| r.target.clone())
    };
    super::vba::read_buttons(&doc.root, sheet);
    for anchor in doc.root.elements() {
        if !anchor.local().ends_with("Anchor")
            || sheet.drawings.len() + sheet.hidden_drawings.len() >= MAX_DRAWINGS
        {
            continue;
        }
        let place = read_anchor(anchor);
        let Some(content) = content_of(anchor) else {
            continue;
        };
        let name = name_of(anchor);
        let own_slicer = slicer_name(anchor);
        let kind = match content.local() {
            // Its own parts say the rest, which are read last.
            _ if let Some(own) = own_slicer => DrawingKind::Slicer(Box::new(Slicer::named(own))),
            "pic" => read_picture(content, target),
            "graphicFrame" => {
                let data = content.path(&["graphic", "graphicData"]);
                let part = data
                    .and_then(|d| d.child("chart"))
                    .and_then(|c| target(c.rel_id("id")));
                match part {
                    Some(part) => match package.document(&part)? {
                        Some(doc) => {
                            DrawingKind::Chart(Box::new(read_chart(&doc.root, &part, palette)))
                        }
                        None => DrawingKind::Other("a chart whose data is missing".into()),
                    },
                    None => DrawingKind::Other("a diagram".into()),
                }
            }
            "sp" | "cxnSp" => read_shape(content, palette),
            _ => DrawingKind::Other("a group of shapes".into()),
        };
        let list = match is_hidden(content) {
            true => &mut sheet.hidden_drawings,
            false => &mut sheet.drawings,
        };
        list.push(Drawing {
            name,
            anchor: place,
            kind,
            setup: read_setup(anchor, content, &links),
        });
    }
    Ok(())
}

fn read_picture(e: &Element, target: impl Fn(Option<String>) -> Option<String>) -> DrawingKind {
    let Some(fill) = e.child("blipFill") else {
        return DrawingKind::Other("a picture".into());
    };
    let part = fill.child("blip").and_then(|b| target(b.rel_id("embed")));
    let Some(part) = part else {
        return DrawingKind::Other("a picture stored outside the file".into());
    };
    let crop = fill.child("srcRect").map(|r| {
        ["l", "t", "r", "b"]
            .map(|side| (r.number(side).unwrap_or(0.0) / 100_000.0).clamp(0.0, 0.99) as f32)
    });
    DrawingKind::Picture {
        part,
        crop: crop.filter(|c| c.iter().any(|v| *v > 0.0)),
    }
}
