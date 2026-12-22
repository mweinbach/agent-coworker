//! A deck as data: an outline, and each slide's shapes with their positions and text.

use serde_json::{Map, Value, json};

use super::chart::{Chart, data_table};
use super::check::check;
use super::deck::{Deck, paragraph_text, slide_title};
use super::draw::{DrawOptions, ShapeBox};
use super::edit::{element_of, shape_paths};
use super::theme::COLOR_SLOTS;
use super::xml::{Element, XmlDoc};
use crate::render::Color;

const MAX_CHART_ROWS: usize = 60;
const MAX_TABLE_ROWS: usize = 100;

#[derive(Debug, Clone, Copy, Default)]
pub struct ReadOptions {
    /// Adds fonts, colors, and other settings of each run.
    pub formatting: bool,
}

fn round(v: f32) -> f64 {
    (f64::from(v) * 10.0).round() / 10.0
}

fn hex(c: Color) -> String {
    format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b)
}

fn put(map: &mut Map<String, Value>, key: &str, value: impl Into<Value>) {
    map.insert(key.into(), value.into());
}

/// A color as operations accept it.
fn color_name(parent: &Element) -> Option<String> {
    let own = parent.child("solidFill")?.elements().next()?;
    match own.local() {
        "srgbClr" => Some(format!("#{}", own.attr("val")?)),
        "schemeClr" => {
            let name = match own.attr("val")? {
                "tx1" | "dk1" => "text1",
                "tx2" | "dk2" => "text2",
                "bg1" | "lt1" => "background1",
                "bg2" | "lt2" => "background2",
                "hlink" => "hyperlink",
                "folHlink" => "followed_hyperlink",
                other => other,
            };
            Some(name.to_owned())
        }
        _ => None,
    }
}

/// A run's own settings. What it inherits is left out.
fn run_json(run: &Element) -> Value {
    let mut out = Map::new();
    put(
        &mut out,
        "text",
        if run.is("br") {
            "\n".to_owned()
        } else {
            run.child("t").map(Element::text).unwrap_or_default()
        },
    );
    if let Some(own) = run.child("rPr") {
        for (name, key) in [("b", "bold"), ("i", "italic")] {
            if let Some(on) = own.flag(name) {
                put(&mut out, key, on);
            }
        }
        if let Some(kind) = own.attr("u") {
            put(&mut out, "underline", kind != "none");
        }
        if let Some(size) = own.num("sz") {
            put(&mut out, "size", round(size / 100.0));
        }
        if let Some(color) = color_name(own) {
            put(&mut out, "color", color);
        }
        if let Some(font) = own.child("latin").and_then(|e| e.attr("typeface")) {
            put(&mut out, "font", font);
        }
        if own.child("hlinkClick").is_some() {
            put(&mut out, "has_link", true);
        }
    }
    Value::Object(out)
}

fn text_json(body: &Element, options: ReadOptions, out: &mut Map<String, Value>) {
    let paragraphs: Vec<&Element> = body.named("p").collect();
    let level = |p: &Element| p.child("pPr").and_then(|e| e.num("lvl")).unwrap_or(0.0) as u32 + 1;
    if options.formatting {
        let list: Vec<Value> = paragraphs
            .iter()
            .map(|p| {
                let runs: Vec<Value> = p
                    .elements()
                    .filter(|e| matches!(e.local(), "r" | "fld" | "br"))
                    .map(run_json)
                    .collect();
                let mut own = Map::new();
                put(&mut own, "level", level(p));
                if let Some(align) = p.child("pPr").and_then(|e| e.attr("algn")) {
                    let align = match align {
                        "ctr" => "center",
                        "r" => "right",
                        "just" => "justify",
                        _ => "left",
                    };
                    put(&mut own, "align", align);
                }
                put(&mut own, "runs", runs);
                Value::Object(own)
            })
            .collect();
        put(out, "paragraphs", list);
        return;
    }
    if paragraphs.iter().any(|p| level(p) > 1) {
        let list: Vec<Value> = paragraphs
            .iter()
            .map(|p| json!({ "text": paragraph_text(p), "level": level(p) }))
            .collect();
        put(out, "paragraphs", list);
    } else {
        let lines: Vec<String> = paragraphs.iter().map(|p| paragraph_text(p)).collect();
        put(out, "text", lines.join("\n"));
    }
}

fn table_json(table: &Element, out: &mut Map<String, Value>) {
    let rows: Vec<&Element> = table.named("tr").collect();
    let cells: Vec<Vec<Value>> = rows
        .iter()
        .take(MAX_TABLE_ROWS)
        .map(|row| {
            row.named("tc")
                .map(|cell| {
                    // Covered by a merged cell
                    if cell.flag("hMerge") == Some(true) || cell.flag("vMerge") == Some(true) {
                        return Value::Null;
                    }
                    let lines: Vec<String> = cell
                        .child("txBody")
                        .into_iter()
                        .flat_map(|b| b.named("p"))
                        .map(paragraph_text)
                        .collect();
                    lines.join("\n").into()
                })
                .collect()
        })
        .collect();
    put(out, "row_count", rows.len());
    put(out, "rows", cells);
    if rows.len() > MAX_TABLE_ROWS {
        put(
            out,
            "note",
            format!("Only the first {MAX_TABLE_ROWS} rows are listed."),
        );
    }
}

fn chart_json(deck: &Deck, part: &str, shape: &Element, out: &mut Map<String, Value>) {
    let doc = shape
        .path(&["graphic", "graphicData", "chart"])
        .and_then(|e| e.prefixed("id"))
        .and_then(|id| deck.package.rel(part, id))
        .and_then(|rel| deck.package.xml(&rel.target).ok());
    let Some(doc) = doc else { return };
    let Some(chart) = Chart::read(&doc.root) else {
        return;
    };
    let mut kinds: Vec<&str> = chart.groups.iter().map(|g| g.kind.name()).collect();
    kinds.dedup();
    put(out, "chart_type", kinds.join(" and "));
    if let Some(title) = chart.title() {
        put(out, "chart_title", title);
    }
    let table = data_table(&chart);
    let count = table.len().saturating_sub(1);
    put(out, "points", count);
    put(
        out,
        "data",
        table
            .into_iter()
            .take(MAX_CHART_ROWS + 1)
            .collect::<Vec<_>>(),
    );
    if count > MAX_CHART_ROWS {
        put(
            out,
            "note",
            format!("Only the first {MAX_CHART_ROWS} points are listed."),
        );
    }
}

fn shape_json(
    deck: &Deck,
    part: &str,
    shape: &ShapeBox,
    element: Option<&Element>,
    options: ReadOptions,
) -> Value {
    let mut out = Map::new();
    put(&mut out, "id", shape.id.as_str());
    put(&mut out, "type", shape.kind);
    if !shape.name.is_empty() {
        put(&mut out, "name", shape.name.as_str());
    }
    if let Some(own) = &shape.placeholder {
        put(&mut out, "placeholder", own.kind.as_str());
    }
    put(&mut out, "x", round(shape.rect.x));
    put(&mut out, "y", round(shape.rect.y));
    put(&mut out, "width", round(shape.rect.w));
    put(&mut out, "height", round(shape.rect.h));
    if shape.rotation != 0.0 {
        put(&mut out, "rotation", round(shape.rotation));
    }
    if let Some(parent) = &shape.parent {
        put(&mut out, "group", parent.as_str());
    }
    if let Some(fill) = shape.fill {
        put(&mut out, "fill", hex(fill));
    }
    let Some(element) = element else {
        return Value::Object(out);
    };
    if let Some(kind) = element
        .path(&["spPr", "prstGeom"])
        .and_then(|e| e.attr("prst"))
        && !matches!(kind, "rect" | "line")
    {
        put(&mut out, "geometry", kind);
    }
    let alt = super::deck::non_visual(element)
        .and_then(|n| n.child("cNvPr"))
        .and_then(|p| p.attr("descr"))
        .filter(|t| !t.is_empty());
    if let Some(alt) = alt {
        put(&mut out, "alt_text", alt);
    }
    if let Some(body) = element.child("txBody") {
        let empty = shape.text.as_ref().is_none_or(|t| t.is_empty);
        if !empty {
            text_json(body, options, &mut out);
            if let Some(text) = &shape.text {
                put(&mut out, "text_size", round(text.smallest));
                if let Some(color) = text.color {
                    put(&mut out, "text_color", hex(color));
                }
            }
        } else if shape.placeholder.is_some() {
            put(&mut out, "text", "");
        }
    }
    match shape.kind {
        "table" => {
            if let Some(table) = element.path(&["graphic", "graphicData", "tbl"]) {
                table_json(table, &mut out);
            }
        }
        "chart" => chart_json(deck, part, element, &mut out),
        _ => {}
    }
    Value::Object(out)
}

/// Whether a slide is left out of the slide show.
pub(super) fn is_hidden(doc: &XmlDoc) -> bool {
    doc.root.flag("show") == Some(false)
}

impl Deck {
    /// The deck at a glance: size, theme, layouts, and slide titles from `from` on.
    pub fn outline(&self, from: usize, count: usize) -> Result<Value, String> {
        let slides = self.slides()?;
        let (width, height) = self.size();
        let mut list = Vec::new();
        for (index, slide) in slides.iter().enumerate().skip(from).take(count) {
            let doc = self.package.xml(&slide.part)?;
            let mut own = Map::new();
            put(&mut own, "slide", slide.id.as_str());
            put(&mut own, "position", index + 1);
            put(
                &mut own,
                "title",
                slide_title(&doc).map_or(Value::Null, Value::from),
            );
            if let Some(layout) = self.chain(&slide.part)?.layout_name() {
                put(&mut own, "layout", layout);
            }
            put(&mut own, "shapes", shape_paths(&doc).len());
            if is_hidden(&doc) {
                put(&mut own, "hidden", true);
            }
            if !self.speaker_notes(&slide.part).trim().is_empty() {
                put(&mut own, "has_notes", true);
            }
            list.push(Value::Object(own));
        }
        let masters = self
            .package
            .rels(&self.main)
            .into_iter()
            .filter(|r| r.is("slideMaster"));
        let theme = masters
            .map(|r| self.theme_of(&r.target))
            .next()
            .unwrap_or_default();
        let colors: Map<String, Value> = COLOR_SLOTS
            .iter()
            .zip(theme.colors)
            .map(|(slot, color)| {
                let name = match *slot {
                    "dk1" => "text1",
                    "lt1" => "background1",
                    "dk2" => "text2",
                    "lt2" => "background2",
                    "hlink" => "hyperlink",
                    "folHlink" => "followed_hyperlink",
                    own => own,
                };
                (name.to_owned(), hex(color).into())
            })
            .collect();
        let layouts: Vec<String> = self.layouts().into_iter().map(|(_, name)| name).collect();
        Ok(json!({
            "slide_count": slides.len(),
            "size": { "width": round(width), "height": round(height), "unit": "points" },
            "theme": {
                "name": theme.name,
                "heading_font": theme.major.latin,
                "body_font": theme.minor.latin,
                "colors": colors,
            },
            "layouts": layouts,
            "slides": list,
        }))
    }

    /// One slide with its shapes, notes, and layout problems.
    pub fn read_slide(&self, index: usize, options: ReadOptions) -> Result<Value, String> {
        let slides = self.slides()?;
        let slide = slides.get(index).ok_or("There is no such slide.")?;
        let doc = self.package.xml(&slide.part)?;
        let drawn = self.draw(
            &slide.part,
            self.first_number() + index,
            DrawOptions::default(),
        )?;
        let paths = shape_paths(&doc);
        let shapes: Vec<Value> = drawn
            .shapes
            .iter()
            .map(|shape| {
                let path = paths.iter().find(|(id, _)| *id == shape.id);
                let element = path.and_then(|(_, path)| element_of(&doc, path));
                shape_json(self, &slide.part, shape, element, options)
            })
            .collect();
        let mut out = Map::new();
        put(&mut out, "slide", slide.id.as_str());
        put(&mut out, "position", index + 1);
        if let Some(layout) = self.chain(&slide.part)?.layout_name() {
            put(&mut out, "layout", layout);
        }
        if is_hidden(&doc) {
            put(&mut out, "hidden", true);
        }
        put(&mut out, "background", hex(drawn.background));
        put(&mut out, "shapes", shapes);
        self.motion(&slide.part)?.write_json(&mut out);
        let notes = self.speaker_notes(&slide.part);
        if !notes.trim().is_empty() {
            put(&mut out, "notes", notes);
        }
        let issues: Vec<Value> = check(&drawn).iter().map(super::Issue::to_json).collect();
        if !issues.is_empty() {
            put(&mut out, "issues", issues);
        }
        Ok(Value::Object(out))
    }

    /// Layout problems on every slide, or on the listed ones.
    pub fn issues(&self, only: Option<&[usize]>) -> Result<Vec<Value>, String> {
        let mut out = Vec::new();
        for (index, slide) in self.slides()?.iter().enumerate() {
            if only.is_some_and(|only| !only.contains(&index)) {
                continue;
            }
            let drawn = self.draw(
                &slide.part,
                self.first_number() + index,
                DrawOptions::default(),
            )?;
            for issue in check(&drawn) {
                let mut own = issue.to_json();
                own["slide"] = slide.id.as_str().into();
                own["position"] = (index + 1).into();
                out.push(own);
            }
        }
        Ok(out)
    }
}
