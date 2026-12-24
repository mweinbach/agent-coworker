//! Fixtures for `blood/slide_shows`, see [`super`].
//!
//! Slides with every kind of effect are taken apart, and pairs of slides morph. The results say what is in each layer and
//! where, in a few numbers for each: the Blood tests of the drawing compare every step of it already.

use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};

use serde_json::{Value, json};
use zip::write::SimpleFileOptions;

use super::expect;
use crate::render::{Color, Fill, Op, Page, RasterOptions, Rect, Transform, encode_png, rasterize};
use crate::slides::{
    Actor, Deck, EFFECTS, Files, Layer, MorphBy, Paint, Part, Passage, Piece, Playing, Pose,
    Slides, Stage, Style, Tint, Variant, View, between, create,
};

const AREA: &str = "slide_shows";
const FONT: &str = "Noto Sans";
const XMLNS: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main""#;

// Decks.

/// The same file on every day and on every computer: it doesn't say when it was made, and all of its text is in the font
/// that comes with both sides.
fn settled(bytes: &[u8]) -> Vec<u8> {
    const NAMED: &str = "typeface=\"";
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut parts = BTreeMap::new();
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).unwrap();
        let mut content = Vec::new();
        file.read_to_end(&mut content).unwrap();
        let name = file.name().unwrap().into_owned();
        if name == "docProps/core.xml" {
            content = br#"<cp:coreProperties xmlns:cp="cp"/>"#.to_vec();
        } else if name.ends_with(".xml") {
            let source = String::from_utf8(content).unwrap();
            let mut pieces = source.split(NAMED);
            let mut out = pieces.next().unwrap().to_owned();
            for piece in pieces {
                let (family, rest) = piece.split_once('"').unwrap();
                let keeps = family.is_empty() || family.starts_with('+');
                let family = if keeps { family } else { FONT };
                out.push_str(&format!("{NAMED}{family}\"{rest}"));
            }
            content = out.into_bytes();
        }
        parts.insert(name, content);
    }
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, content) in &parts {
        writer
            .start_file(name.as_str(), SimpleFileOptions::default())
            .unwrap();
        writer.write_all(content).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// A deck with these shapes on its slides, after some operations.
fn deck_of(slides: &[String], operations: &[Value]) -> Vec<u8> {
    let blank: Vec<Value> = slides
        .iter()
        .map(|_| json!({ "layout": "blank" }))
        .collect();
    let spec = json!({ "title": "Shows", "slides": blank });
    let mut deck = create(spec.as_object().unwrap(), &Files::new()).unwrap().0;
    for (own, shapes) in deck.slides().unwrap().iter().zip(slides) {
        let source = format!(
            r#"<p:sld {XMLNS}><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>{shapes}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>"#
        );
        // The timing of a slide stands after its shapes here.
        let source = match source.split_once("<p:timing>") {
            None => source,
            Some((head, rest)) => {
                let (timing, tail) = rest.split_once("</p:timing>").unwrap();
                format!("{head}{tail}").replace(
                    "</p:sld>",
                    &format!("<p:timing>{timing}</p:timing></p:sld>"),
                )
            }
        };
        deck.package.put_bytes(&own.part, source.into_bytes());
    }
    if !operations.is_empty() {
        deck.edit(operations, &Files::new()).unwrap();
    }
    settled(&deck.save().unwrap())
}

fn frame(x: i32, y: i32, w: i32, h: i32, more: &str) -> String {
    let [x, y, w, h] = [x, y, w, h].map(|v| v * 12_700);
    format!(r#"<a:xfrm{more}><a:off x="{x}" y="{y}"/><a:ext cx="{w}" cy="{h}"/></a:xfrm>"#)
}

fn shape(id: u32, name: &str, frame: &str, geometry: &str, look: &str, text: &str) -> String {
    let text = match text {
        "" => String::new(),
        text => format!("<p:txBody><a:bodyPr/>{text}</p:txBody>"),
    };
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="{name}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr>{frame}<a:prstGeom prst="{geometry}"><a:avLst/></a:prstGeom>{look}</p:spPr>{text}</p:sp>"#
    )
}

fn run(more: &str, inside: &str, text: &str) -> String {
    format!(r#"<a:r><a:rPr sz="1600"{more}>{inside}</a:rPr><a:t>{text}</a:t></a:r>"#)
}

fn fill(color: &str) -> String {
    format!(r#"<a:solidFill><a:srgbClr val="{color}"/></a:solidFill>"#)
}

fn line(color: &str) -> String {
    format!(r#"<a:ln w="25400">{}</a:ln>"#, fill(color))
}

/// Shapes of all kinds: a text with bullets, a turned one, a line, a group, a table, a turned over one with a gradient, and
/// a text with lines and colors.
fn content() -> String {
    let bullet = r#"<a:pPr marL="342900" indent="-342900"><a:buChar char="•"/></a:pPr>"#;
    let text = format!(
        "<a:p>{bullet}{}{}{}</a:p><a:p/><a:p>{bullet}{}</a:p>",
        run("", "", "One "),
        run(r#" b="1""#, &fill("CC2200"), "strong"),
        run(r#" i="1""#, "", " word that goes to a second line"),
        run("", "", "Two – déjà vu"),
    );
    let paragraph = |text: &str| format!("<a:p>{}</a:p>", run("", "", text));
    let cell = |text: &str| {
        format!(
            "<a:tc><a:txBody><a:bodyPr/><a:lstStyle/>{}</a:txBody><a:tcPr/></a:tc>",
            paragraph(text)
        )
    };
    let gradient = r#"<a:gradFill><a:gsLst><a:gs pos="0"><a:srgbClr val="FF8800"/></a:gs><a:gs pos="100000"><a:srgbClr val="0088FF"/></a:gs></a:gsLst><a:lin ang="2700000"/></a:gradFill>"#;
    let shadow = r#"<a:effectLst><a:outerShdw blurRad="50800" dist="38100" dir="2700000"><a:srgbClr val="000000"><a:alpha val="40000"/></a:srgbClr></a:outerShdw></a:effectLst>"#;
    let lines = format!(
        "<a:p>{}{}{}</a:p>",
        run(r#" u="sng""#, "", "below"),
        run("", "", " and "),
        run(
            r#" strike="sngStrike""#,
            r#"<a:highlight><a:srgbClr val="FFFF00"/></a:highlight>"#,
            "behind"
        ),
    );
    [
        shape(4, "Text", &frame(40, 30, 260, 150, ""), "roundRect", &format!("{}{}", fill("EEDDAA"), line("333333")), &text),
        shape(5, "Turned", &frame(330, 40, 200, 100, r#" rot="1800000""#), "ellipse", &format!("{}{shadow}", fill("99CCEE")), &format!("{}{}", paragraph("Turned"), paragraph("text"))),
        format!(r#"<p:cxnSp><p:nvCxnSpPr><p:cNvPr id="6" name="Line"/><p:cNvCxnSpPr/><p:nvPr/></p:nvCxnSpPr><p:spPr>{}<a:prstGeom prst="line"><a:avLst/></a:prstGeom>{}</p:spPr></p:cxnSp>"#, frame(560, 40, 200, 90, ""), line("AA0044")),
        format!(
            r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="7" name="Group"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr>{}</p:grpSpPr>{}{}</p:grpSp>"#,
            frame(40, 220, 200, 120, r#" rot="600000""#).replace("</a:xfrm>", r#"<a:chOff x="0" y="0"/><a:chExt cx="2540000" cy="1524000"/></a:xfrm>"#),
            shape(71, "Inner", &frame(0, 0, 90, 120, ""), "rect", &fill("66AA66"), &paragraph("In")),
            shape(72, "Other", &frame(110, 20, 90, 80, ""), "triangle", &line("6600AA"), ""),
        ),
        format!(
            r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="8" name="Table"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr>{}<a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl><a:tblPr/><a:tblGrid><a:gridCol w="1270000"/><a:gridCol w="1270000"/></a:tblGrid><a:tr h="400000">{}{}</a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>"#,
            frame(300, 230, 200, 40, "").replace("a:xfrm", "p:xfrm"),
            cell("a cell"),
            cell("more")
        ),
        shape(9, "Over", &frame(560, 200, 180, 120, r#" flipH="1" rot="-900000""#), "wedgeRoundRectCallout", gradient, &paragraph("Said")),
        shape(11, "Lines", &frame(300, 360, 300, 60, ""), "rect", "", &lines),
    ]
    .concat()
}

/// Which text and shapes effects are tried on. Letters that change their color keep the lines and colors around them in one
/// of the two sides only, and what color a table or a group gets is not the same, so those only get other effects.
const MOVED: [u32; 7] = [4, 11, 5, 7, 9, 8, 6];

fn changes_text(name: &str) -> bool {
    matches!(
        name,
        "font_color"
            | "object_color"
            | "color_pulse"
            | "darken"
            | "lighten"
            | "desaturate"
            | "complementary_color"
            | "underline"
            | "bold_flash"
            | "bold_reveal"
            | "wave"
            | "line_color"
            | "fill_color"
    )
}

/// Seven effects on each slide, so that every kind comes with every way to go through a text.
fn effects() -> (usize, Vec<Value>) {
    let mut all = Vec::new();
    for kind in EFFECTS {
        all.push((kind, None));
        if kind.leaves {
            all.push((kind, Some("exit")));
        }
    }
    let mut out: Vec<Value> = Vec::new();
    let mut slides: Vec<Vec<u32>> = Vec::new();
    for (n, (kind, class)) in all.iter().enumerate() {
        let can_take = |id: u32| !changes_text(kind.name) || matches!(id, 4 | 5 | 9);
        let free = |used: &Vec<u32>| {
            let from = n % MOVED.len();
            let ids = MOVED[from..].iter().chain(&MOVED[..from]).copied();
            ids.into_iter()
                .find(|id| can_take(*id) && !used.contains(id))
        };
        let found = slides
            .iter()
            .enumerate()
            .find_map(|(i, used)| Some((i, free(used)?)));
        let (slide, id) = found.unwrap_or_else(|| (slides.len(), free(&Vec::new()).unwrap()));
        if slide == slides.len() {
            slides.push(Vec::new());
        }
        slides[slide].push(id);
        let mut own = json!({ "op": "add_animation", "slide": slide + 1, "shape": id.to_string(), "effect": kind.name });
        if let Some(class) = class {
            own["kind"] = json!(class);
        }
        if kind.needs_color {
            own["color"] = json!("#118844");
        }
        if kind.name == "custom_path" {
            own["path"] = json!("M 0 0 L 0.1 0.2 E");
        }
        let has_text = matches!(id, 4 | 5 | 9 | 11);
        match n % 4 {
            1 if has_text => own["text_by"] = json!("letter"),
            2 if has_text => own["text_by"] = json!("word"),
            3 if has_text => own["by_paragraph"] = json!(true),
            _ => {}
        }
        if n % 3 == 1 {
            own["start"] = json!("with_previous");
        }
        out.push(own);
    }
    (slides.len(), out)
}

/// The timing with one effect that a click starts, for what no operation makes.
fn one_effect(node: &str, steps: &str, target: &str) -> String {
    let steps = steps.replace("TARGET", &format!("<p:tgtEl>{target}</p:tgtEl>"));
    format!(
        r#"<p:timing><p:tnLst><p:par><p:cTn id="1" dur="indefinite" restart="never" nodeType="tmRoot"><p:childTnLst><p:seq concurrent="1" nextAc="seek"><p:cTn id="2" dur="indefinite" nodeType="mainSeq"><p:childTnLst><p:par><p:cTn id="3" fill="hold"><p:stCondLst><p:cond delay="indefinite"/></p:stCondLst><p:childTnLst><p:par><p:cTn id="4" fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst><p:childTnLst><p:par><p:cTn id="5" {node} fill="hold" nodeType="clickEffect"><p:stCondLst><p:cond delay="0"/></p:stCondLst>{steps}</p:cTn></p:par></p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:seq></p:childTnLst></p:cTn></p:par></p:tnLst></p:timing>"#
    )
}

const FADE: &str = r#"<p:childTnLst><p:set><p:cBhvr><p:cTn id="6" dur="1" fill="hold"/>TARGET<p:attrNameLst><p:attrName>style.visibility</p:attrName></p:attrNameLst></p:cBhvr><p:to><p:strVal val="visible"/></p:to></p:set><p:animEffect transition="in" filter="fade"><p:cBhvr><p:cTn id="7" dur="500"/>TARGET</p:cBhvr></p:animEffect></p:childTnLst>"#;
const BOLD: &str = r#"<p:childTnLst><p:animClr clrSpc="hsl" dir="cw"><p:cBhvr><p:cTn id="6" dur="500" fill="hold"/>TARGET<p:attrNameLst><p:attrName>style.color</p:attrName></p:attrNameLst></p:cBhvr><p:by><p:hsl h="7200000" s="0" l="50000"/></p:by></p:animClr><p:set><p:cBhvr><p:cTn id="7" dur="500" fill="hold"/>TARGET<p:attrNameLst><p:attrName>style.fontWeight</p:attrName></p:attrNameLst></p:cBhvr><p:to><p:strVal val="bold"/></p:to></p:set></p:childTnLst>"#;
const ENTRANCE: &str = r#"presetID="10" presetClass="entr" presetSubtype="0""#;
const EMPHASIS: &str = r#"presetID="22" presetClass="emph" presetSubtype="0""#;

/// Effects on some letters, some paragraphs, the shape without its text, and letters in another form.
fn special() -> Vec<String> {
    let target = |inside: &str| format!(r#"<p:spTgt spid="4">{inside}</p:spTgt>"#);
    let letters = target(r#"<p:txEl><p:charRg st="6" end="13"/></p:txEl>"#);
    let paragraphs = target(r#"<p:txEl><p:pRg st="1" end="2"/></p:txEl>"#);
    let by = |kind: &str| {
        format!(
            r#"<p:iterate type="{kind}" backwards="1"><p:tmPct val="10000"/></p:iterate>{BOLD}"#
        )
    };
    [
        one_effect(ENTRANCE, FADE, &letters),
        one_effect(ENTRANCE, FADE, &paragraphs),
        one_effect(ENTRANCE, FADE, &target("<p:bg/>")),
        one_effect(EMPHASIS, BOLD, &target("")),
        one_effect(EMPHASIS, &by("lt"), &target("")),
        one_effect(EMPHASIS, &by("wd"), &target("")),
    ]
    .iter()
    .map(|timing| format!("{}{timing}", content()))
    .collect()
}

fn moves() -> Vec<u8> {
    let (count, operations) = effects();
    let mut slides = special();
    let before = slides.len();
    slides.extend((0..count).map(|_| content()));
    let operations: Vec<Value> = operations
        .into_iter()
        .map(|mut own| {
            own["slide"] = json!(own["slide"].as_u64().unwrap() + before as u64);
            own
        })
        .collect();
    deck_of(&slides, &operations)
}

/// Slides that follow each other in a morph. Their shapes move, change, come and go.
fn morphs() -> Vec<u8> {
    let paragraph = |text: &str| format!("<a:p>{}</a:p>", run("", "", text));
    let text = paragraph("alpha beta gamma one two");
    let other = format!(
        "{}{}",
        paragraph("gamma alpha delta"),
        paragraph("two one Beta")
    );
    let plain = |color: &str| format!("{}{}", fill(color), line("333333"));
    let gradient = |from: &str, to: &str| {
        format!(
            r#"<a:gradFill><a:gsLst><a:gs pos="0"><a:srgbClr val="{from}"/></a:gs><a:gs pos="100000"><a:srgbClr val="{to}"/></a:gs></a:gsLst><a:lin ang="0"/></a:gradFill>"#
        )
    };
    let pale =
        r#"<a:solidFill><a:srgbClr val="0000FF"><a:alpha val="50000"/></a:srgbClr></a:solidFill>"#;
    let wide = |more: &str| frame(400, 200, 400, 250, more);
    let slides = [
        [
            shape(
                4,
                "Box",
                &frame(40, 40, 200, 100, ""),
                "roundRect",
                &plain("FF0000"),
                &text,
            ),
            shape(
                5,
                "!!Mark",
                &frame(300, 40, 100, 100, ""),
                "ellipse",
                &fill("00AA00"),
                "",
            ),
            shape(
                6,
                "Fades",
                &frame(450, 40, 100, 100, ""),
                "rect",
                &fill("AA00AA"),
                "",
            ),
            shape(
                7,
                "Goes",
                &frame(600, 40, 100, 100, ""),
                "rect",
                &fill("AAAA00"),
                "",
            ),
        ]
        .concat(),
        [
            shape(
                8,
                "!!Mark",
                &frame(20, 300, 220, 160, r#" rot="2700000""#),
                "ellipse",
                pale,
                "",
            ),
            shape(
                4,
                "Box",
                &wide(r#" rot="5400000""#),
                "roundRect",
                &plain("0000FF"),
                &text,
            ),
            shape(
                6,
                "Fades",
                &frame(450, 40, 100, 100, ""),
                "star5",
                &fill("AA00AA"),
                "",
            ),
            shape(
                9,
                "New",
                &frame(700, 40, 100, 100, ""),
                "rect",
                &gradient("FF0000", "00FF00"),
                "",
            ),
        ]
        .concat(),
        [
            shape(4, "Box", &wide(""), "roundRect", &plain("0000FF"), &other),
            shape(
                9,
                "New",
                &frame(500, 40, 200, 100, r#" flipH="1""#),
                "rect",
                &gradient("0000FF", "FFFF00"),
                "",
            ),
            shape(6, "Fades", &frame(10, 40, 0, 0, ""), "star5", "", ""),
        ]
        .concat(),
        content(),
        content()
            .replace("CC2200", "00AACC")
            .replace("Two – déjà", "Too – déjà")
            .replace("a cell", "other"),
    ];
    deck_of(&slides, &[])
}

// What is in a layer.

fn short(value: f32) -> Value {
    json!((f64::from(value) * 100.0).round() / 100.0)
}

fn numbers(all: &[f32]) -> Value {
    all.iter().copied().map(short).collect()
}

fn rect(r: &Rect) -> Value {
    numbers(&[r.x, r.y, r.w, r.h])
}

/// What is drawn, in numbers that hardly change when something is hardly changed.
#[derive(Default)]
struct Sum {
    text: String,
    /// Paths, where they start, and their colors.
    paths: f32,
    path: [f32; 6],
    /// Letters, where they are, their numbers and colors.
    glyphs: f32,
    glyph: [f32; 6],
    /// Pictures and where they are.
    images: f32,
    image: [f32; 2],
    shadows: f32,
}

fn add(to: &mut [f32], more: &[f32]) {
    for (sum, own) in to.iter_mut().zip(more) {
        *sum += own;
    }
}

fn place(t: Transform, x: f32, y: f32) -> [f32; 2] {
    let mut point = tiny_skia::Point::from_xy(x, y);
    t.map_point(&mut point);
    [point.x, point.y]
}

fn color(c: Color) -> f32 {
    f32::from(c.r) + f32::from(c.g) * 2.0 + f32::from(c.b) * 3.0 + f32::from(c.a) * 4.0
}

impl Sum {
    fn visit(&mut self, ops: &[Op], t: Transform) {
        for op in ops {
            match op {
                Op::Path {
                    path, fill, stroke, ..
                } => {
                    self.paths += 1.0;
                    let start = path.points()[0];
                    let [x, y] = place(t, start.x, start.y);
                    let inside = match fill {
                        None => 0.0,
                        Some(Fill::Solid(own)) => color(*own),
                        Some(Fill::Linear { stops, .. } | Fill::Radial { stops, .. }) => {
                            stops.iter().map(|s| color(s.color)).sum::<f32>()
                        }
                        Some(Fill::Tile { .. }) => 1.0,
                    };
                    let (outside, width) = stroke
                        .as_ref()
                        .map_or((0.0, 0.0), |s| (color(s.color), s.width));
                    add(&mut self.path, &[x, y, inside, outside, width]);
                }
                Op::Glyphs(run) => {
                    self.text.push_str(&run.text);
                    for glyph in &run.glyphs {
                        self.glyphs += 1.0;
                        let [x, y] = place(t, run.x + glyph.x, run.y + glyph.y);
                        add(
                            &mut self.glyph,
                            &[x, y, glyph.id as f32, color(run.color), run.size],
                        );
                    }
                }
                Op::Image { rect, .. } => {
                    self.images += 1.0;
                    add(&mut self.image, &place(t, rect.x, rect.y));
                }
                Op::Group { transform, ops, .. } => self.visit(ops, transform.post_concat(t)),
                Op::Shadow { ops, .. } => {
                    self.shadows += 1.0;
                    self.visit(ops, t);
                }
                Op::Link { .. } => {}
            }
        }
    }

    /// The means of all numbers. Lines and colors around letters that move are cut in another way in Blood.
    fn value(&self, with_paths: bool) -> Value {
        let mut out = vec![json!(self.text.replace(char::is_whitespace, ""))];
        let mut part = |count: f32, all: &[f32]| {
            out.push(short(count));
            out.push(all.iter().map(|sum| short(sum / count.max(1.0))).collect());
        };
        part(self.glyphs, &self.glyph[..5]);
        if with_paths {
            part(self.paths, &self.path[..5]);
            part(self.images, &self.image);
            out.push(short(self.shadows));
        }
        json!(out)
    }
}

fn drawn(page: &Page) -> Sum {
    let mut out = Sum::default();
    out.visit(&page.ops, Transform::identity());
    out
}

fn part_text(part: Part) -> String {
    match part {
        Part::Whole => "whole".into(),
        Part::Body => "body".into(),
        Part::Paragraphs(from, to) => format!("p {from} {to}"),
        Part::Letters(from, to) => format!("l {from} {to}"),
    }
}

fn variant_text(own: &Variant) -> String {
    let mut out: Vec<String> = own
        .styles
        .iter()
        .map(|style| match style {
            Style::Bold(on) => format!("bold {on}"),
            Style::Italic(on) => format!("italic {on}"),
            Style::Underline(on) => format!("underline {on}"),
            Style::Size(size) => format!("size {}", (size * 100.0).round()),
            Style::Font(name) => format!("font {name}"),
        })
        .collect();
    if let Some((paint, tint)) = &own.color {
        let name = match paint {
            Paint::Fill => "fill",
            Paint::Line => "line",
            Paint::Text => "text",
        };
        let whole = |all: [f32; 3]| all.map(|n| (n * 100.0).round().to_string()).join(" ");
        out.push(match tint {
            Tint::To(c) => format!("{name} to {} {} {} {}", c.r, c.g, c.b, c.a),
            Tint::By(a, b, c) => format!("{name} by {}", whole([*a, *b, *c])),
            Tint::Add(a, b, c) => format!("{name} add {}", whole([*a, *b, *c])),
        });
    }
    out.join(", ")
}

/// The looks of a layer, by name, as they come in no order.
fn looks(layer: &Layer, with_paths: bool) -> Value {
    let mut out: Vec<(String, Value)> = layer
        .looks
        .iter()
        .map(|(variant, place, page)| {
            let sum = drawn(page);
            let is_plain = sum.paths == 0.0 || with_paths;
            let name = variant_text(variant);
            let place = if is_plain { rect(place) } else { Value::Null };
            (name.clone(), json!([name, place, sum.value(with_paths)]))
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.into_iter().map(|own| own.1).collect()
}

fn layer(own: &Layer) -> Value {
    let bits: Value = own
        .bits
        .iter()
        .map(|(spot, bit)| {
            let sum = drawn(&bit.page);
            // Where there are lines around the letters, only the letters are the same.
            let place = if sum.paths == 0.0 {
                rect(&bit.rect)
            } else {
                Value::Null
            };
            let chars = [spot.letter, spot.word, spot.chars.0, spot.chars.1];
            json!([chars, place, sum.value(false), looks(bit, false)])
        })
        .collect();
    json!({
        "part": own.part.map(part_text),
        "rect": rect(&own.rect),
        "frame": rect(&own.frame),
        "drawn": drawn(&own.page).value(true),
        "looks": looks(own, true),
        "bits": bits,
    })
}

fn stage_value(stage: &Stage) -> Value {
    let pieces = stage.pieces.iter().map(|piece| match piece {
        Piece::Still(own) => json!({ "still": layer(own) }),
        Piece::Moves(actor) => json!({
            "shape": actor.shape.id,
            "frame": rect(&actor.frame),
            "layers": actor.layers.iter().map(layer).collect::<Value>(),
        }),
    });
    let opening = |view| drawn(&stage.opening(view)).value(true);
    json!({
        "pieces": pieces.collect::<Value>(),
        "opening": [opening(View::Whole), opening(View::Background), opening(View::Content)],
    })
}

// Where things are.

fn pose(pose: &Pose) -> Value {
    if !pose.is_visible {
        return json!(0);
    }
    // Places are in shares of the slide.
    let [x, y] = [pose.shift.0, pose.shift.1].map(|v| v * 100.0);
    let many = pose.regions.as_ref().map(|own| own.len().min(4) as f32);
    numbers(&[
        pose.opacity,
        x,
        y,
        pose.scale.0,
        pose.scale.1,
        pose.turn,
        many.unwrap_or(-1.0),
        pose.dress.colors.iter().map(|own| own.2).sum::<f32>(),
    ])
}

fn share(stage: &Stage, r: &Rect) -> Rect {
    Rect::new(
        r.x / stage.width,
        r.y / stage.height,
        r.w / stage.width,
        r.h / stage.height,
    )
}

/// Every actor, its layers, and three letters of each.
fn poses(stage: &Stage, actor: &Actor, playing: &Playing, now: f64) -> Value {
    let id = actor.shape.id.as_str();
    let part = |part: Part, frame: &Rect| {
        pose(&playing.pose(&stage.timeline, (id, part), share(stage, frame), now))
    };
    let mut out = vec![part(Part::Whole, &actor.frame)];
    for own in &actor.layers {
        let Some(name) = own.part else { continue };
        out.push(part(name, &own.frame));
        let (Part::Paragraphs(n, _), count @ 1..) = (name, own.bits.len()) else {
            continue;
        };
        for i in [0, count / 2, count - 1] {
            let (spot, bit) = &own.bits[i];
            let base = share(stage, &bit.frame);
            out.push(pose(&playing.pose_text(
                &stage.timeline,
                (id, n),
                spot,
                base,
                now,
            )));
        }
    }
    json!(out)
}

/// The slide after each click, at three times of what that starts.
fn frames(stage: &Stage) -> Value {
    let mut playing = Playing::default();
    let mut out = Vec::new();
    let mut now = 0.0;
    while let Some(step) = playing.next(&stage.timeline, now) {
        let length = step
            .effects
            .iter()
            .map(|e| f64::from(e.end()))
            .fold(0.0, f64::max)
            .min(20.0);
        for time in [0.0, 0.3, 0.8] {
            let actors = stage.actors();
            let own = actors.map(|actor| poses(stage, actor, &playing, now + length * time));
            out.push(own.collect::<Value>());
        }
        now += length + 0.5;
    }
    json!(out)
}

fn passage(own: &Passage) -> Value {
    let look = |look: Option<&(Rect, Page)>| {
        look.map(|(place, page)| json!([rect(place), drawn(page).value(true)]))
    };
    match own {
        Passage::Steps { looks, is_clear } => json!([
            if *is_clear { "clear" } else { "steps" },
            looks.len(),
            look(looks.first()),
            look(looks.get(looks.len() / 2)),
            look(looks.last()),
        ]),
        Passage::Fades { from, to } => {
            json!(["fades", look(from.as_ref()), look(to.as_ref())])
        }
    }
}

// The comparisons.

fn stages(deck: &Deck, is_split: bool) -> Vec<Stage> {
    let slides = deck.slides().unwrap();
    let all = slides.iter().enumerate();
    all.map(|(i, own)| deck.stage(&own.part, i + 1, is_split).unwrap())
        .collect()
}

fn put_lines(name: &str, all: &[Value]) {
    let all: Vec<String> = all.iter().map(Value::to_string).collect();
    expect(AREA, name, format!("[\n{}\n]\n", all.join(",\n")));
}

fn put_pixels(name: &str, page: &Page) {
    let options = RasterOptions {
        scale: 0.5,
        ..RasterOptions::default()
    };
    let png = encode_png(&rasterize(page, options).unwrap()).unwrap();
    expect(AREA, &format!("pixels/{name}.png"), png);
}

/// All layers in their places, as if everything was there and at rest.
fn put_together(stage: &Stage) -> Page {
    let mut out = Page::new(stage.width, stage.height);
    let mut put = |own: &Layer| {
        out.ops.push(Op::Group {
            transform: Transform::from_translate(own.rect.x, own.rect.y),
            clip: None,
            opacity: 1.0,
            ops: own.page.ops.clone(),
        });
    };
    for piece in &stage.pieces {
        match piece {
            Piece::Still(own) => put(own),
            Piece::Moves(actor) => {
                for own in &actor.layers {
                    put(own);
                    own.bits.iter().for_each(|(_, bit)| put(bit));
                }
            }
        }
    }
    out
}

#[test]
fn slides_with_every_effect_are_taken_apart() {
    let bytes = moves();
    expect(AREA, "moves.pptx", &bytes);
    let deck = Deck::open(&bytes).unwrap();
    let all = stages(&deck, false);
    put_lines(
        "moves.json",
        &all.iter().map(stage_value).collect::<Vec<_>>(),
    );
    put_lines("frames.json", &all.iter().map(frames).collect::<Vec<_>>());
    put_pixels("effects", &put_together(all.last().unwrap()));
    put_pixels("opening", &all[1].opening(View::Whole));
}

#[test]
fn slides_morph() {
    let bytes = morphs();
    expect(AREA, "morphs.pptx", &bytes);
    let deck = Deck::open(&bytes).unwrap();
    let all = stages(&deck, true);
    let mut out = Vec::new();
    for two in all.windows(2) {
        for by in [MorphBy::Object, MorphBy::Word, MorphBy::Character] {
            let pairs = two[0].morph(&two[1], by);
            if out.is_empty() {
                let Passage::Steps { looks, .. } = &pairs[0].passages[0] else {
                    panic!("the box changes in steps");
                };
                put_pixels("half_way", &looks[looks.len() / 2].1);
            }
            let pairs = pairs.iter().map(|own| {
                let ways: Value = own.passages.iter().map(passage).collect();
                json!([own.from, own.to, ways])
            });
            out.push(pairs.collect::<Value>());
        }
    }
    put_lines("morphs.json", &out);
    let (a, b) = (
        Rect::new(1.0, 2.0, 30.0, 40.0),
        Rect::new(5.0, -2.0, 0.0, 60.0),
    );
    let shares = [0.0, 0.25, 0.5, 1.0].map(|share| rect(&between(a, b, share)));
    put_lines("between.json", &shares);
}

/// The decks of other areas: how they come apart, and where their video and sound are.
#[test]
fn other_decks_are_taken_apart() {
    macro_rules! deck {
        ($name:literal) => {
            include_bytes!(concat!("../../tests/fixtures/interop/", $name)).as_slice()
        };
    }
    let decks = [
        deck!("slide_layout/drawings.pptx"),
        deck!("slide_layout/tools_first.pptx"),
        deck!("slide_layout/tools_last.pptx"),
        deck!("slide_motion/captions.pptx"),
        deck!("slide_motion/layouts.pptx"),
        deck!("slide_motion/media.pptx"),
    ];
    let mut out = Vec::new();
    for bytes in decks {
        // Blood only has the font that comes with it, whatever a file asks for.
        let deck = Deck::open(&settled(bytes)).unwrap();
        let all = Slides::of(deck.clone()).unwrap();
        for (i, own) in deck.slides().unwrap().iter().enumerate() {
            let spots = all.media(i);
            let spots = spots.iter().map(|s| {
                let place = numbers(&[s.area.x, s.area.y, s.area.w, s.area.h].map(|v| v * 100.0));
                json!([s.shape, s.name, s.is_video, place])
            });
            let split = [false, true].map(|is_split| {
                let stage = deck.stage(&own.part, i + 1, is_split).unwrap();
                let pieces = stage.pieces.iter().map(|piece| match piece {
                    Piece::Still(own) => json!([rect(&own.rect), drawn(&own.page).value(true)]),
                    Piece::Moves(actor) => {
                        let layers = actor.layers.iter().map(|own| {
                            json!([
                                rect(&own.rect),
                                drawn(&own.page).value(true),
                                own.looks.len(),
                                own.bits.len()
                            ])
                        });
                        json!([actor.shape.id, layers.collect::<Value>()])
                    }
                });
                pieces.collect::<Value>()
            });
            out.push(
                json!({ "media": spots.collect::<Value>(), "moving": split[0], "split": split[1] }),
            );
        }
    }
    put_lines("others.json", &out);
}

// How long it takes.

const WORDS: [&str; 12] = [
    "north",
    "river",
    "stone",
    "paper",
    "cloud",
    "green",
    "metal",
    "carries",
    "between",
    "following",
    "considerable",
    "of",
];

fn words(seed: &mut u64, count: usize) -> String {
    let all: Vec<&str> = (0..count)
        .map(|_| {
            *seed = *seed * 48271 % 2147483647;
            WORDS[(*seed % 12) as usize]
        })
        .collect();
    all.join(" ")
}

fn speed_shape(id: usize, at: [usize; 4], color: &str, words: &str) -> String {
    let [x, y, w, h] = at.map(|v| v as i32);
    let look = format!(
        r#"{}<a:ln w="12700">{}</a:ln>"#,
        fill(color),
        fill("222222")
    );
    let text = format!(r#"<a:p><a:r><a:rPr sz="800"/><a:t>{words}</a:t></a:r></a:p>"#);
    let name = format!("Shape {id}");
    shape(
        id as u32,
        &name,
        &frame(x, y, w, h, ""),
        "roundRect",
        &look,
        &text,
    )
    .replace(
        "<a:bodyPr/>",
        r#"<a:bodyPr lIns="0" tIns="0" rIns="0" bIns="0"/>"#,
    )
}

fn speed_effects(count: usize, names: &[&str], more: &[(&str, Value)]) -> Vec<Value> {
    let one = |i: usize| {
        let mut own = json!({
            "op": "add_animation", "slide": 1, "shape": (10 + i).to_string(), "effect": names[i % names.len()],
            "duration": 2, "start": if i == 0 { "on_click" } else { "with_previous" },
        });
        if names[i % names.len()].contains("color") {
            own["color"] = json!("#FF0000");
        }
        for (name, value) in more {
            own[*name] = value.clone();
        }
        own
    };
    (0..count).map(one).collect()
}

fn resident() -> f64 {
    let pid = std::process::id().to_string();
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid])
        .output();
    let out = String::from_utf8(out.unwrap().stdout).unwrap();
    out.trim().parse::<f64>().unwrap() / 1024.0
}

/// Prints the middle of the times that something takes, and the memory that each result needs.
fn measure<T>(name: &str, count: usize, mut run: impl FnMut() -> T) {
    let mut times = Vec::new();
    drop(run());
    for _ in 0..count {
        let start = std::time::Instant::now();
        let own = std::hint::black_box(run());
        times.push(start.elapsed().as_secs_f64() * 1e6);
        drop(own);
    }
    times.sort_by(f64::total_cmp);
    let before = resident();
    let kept: Vec<T> = (0..50).map(|_| run()).collect();
    let each = (resident() - before) / kept.len() as f64;
    println!(
        "{name}: {:.1} µs, {each:.2} MiB each",
        times[times.len() / 2]
    );
}

/// Prints how long the slides take that `blood bench -k slide_shows` takes apart:
/// `cargo test --release -p cowork-office --lib slide_shows::speed -- --ignored --nocapture`.
#[test]
#[ignore = "only measures"]
fn speed() {
    let mut seed = 7;
    let shapes: String = (0..150)
        .map(|i| {
            speed_shape(
                10 + i,
                [i % 15 * 60 + 10, i / 15 * 50 + 10, 55, 45],
                "88AAEE",
                &words(&mut seed, 3),
            )
        })
        .collect();
    let names = [
        "fly",
        "wipe",
        "spin",
        "fill_color",
        "zoom",
        "pulse",
        "random_bars",
        "arc",
        "fade",
        "transparency",
    ];
    let shapes = deck_of(&[shapes], &speed_effects(150, &names, &[]));
    let text = format!(
        "{}abcde fghij klmno pqrst uvwxy",
        "abcde fghij klmno pqrst uvwxy ".repeat(3)
    );
    let letters: String = (0..6)
        .map(|i| {
            speed_shape(
                10 + i,
                [i % 3 * 300 + 10, i / 3 * 250 + 10, 280, 200],
                "88AAEE",
                &text,
            )
        })
        .collect();
    let by_letter = [("text_by", json!("letter")), ("text_delay", json!(1))];
    let letters = deck_of(
        &[letters],
        &speed_effects(6, &["fly", "fade", "font_color"], &by_letter),
    );
    for (name, bytes) in [("150 shapes", shapes), ("600 letters", letters)] {
        let deck = Deck::open(&bytes).unwrap();
        let part = deck.slides().unwrap()[0].part.clone();
        measure(&format!("stage of {name}"), 40, || {
            deck.stage(&part, 1, false).unwrap()
        });
        let stage = deck.stage(&part, 1, false).unwrap();
        let mut playing = Playing::default();
        playing.next(&stage.timeline, 0.0);
        let mut time = 0.0;
        // What a show asks for in each frame.
        measure(&format!("frame of {name}"), 40, || {
            time = (time + 1.0 / 60.0) % 2.0;
            let mut out = Vec::new();
            for actor in stage.actors() {
                let id = actor.shape.id.as_str();
                out.push(playing.pose(
                    &stage.timeline,
                    (id, Part::Whole),
                    share(&stage, &actor.frame),
                    time,
                ));
                for own in &actor.layers {
                    let Some(part) = own.part else { continue };
                    out.push(playing.pose(
                        &stage.timeline,
                        (id, part),
                        share(&stage, &own.frame),
                        time,
                    ));
                    let Part::Paragraphs(n, _) = part else {
                        continue;
                    };
                    out.extend(own.bits.iter().map(|(spot, bit)| {
                        playing.pose_text(
                            &stage.timeline,
                            (id, n),
                            spot,
                            share(&stage, &bit.frame),
                            time,
                        )
                    }));
                }
            }
            out
        });
    }
    let slides = [0, 1].map(|n| {
        let one = |i: usize| {
            let mut seed = 7 + i as u64;
            let mut words = words(&mut seed, 10);
            let at = if n == 0 { i } else { 99 - i };
            if n == 1 {
                let (first, rest) = words.split_once(' ').unwrap();
                words = format!(" {rest} {first}");
            }
            speed_shape(
                10 + i,
                [at % 10 * 93 + 10, at / 10 * 52 + 10, 90, 48],
                ["88AAEE", "EE8844"][n],
                &words,
            )
        };
        (0..100).map(one).collect::<String>()
    });
    let deck = Deck::open(&deck_of(&slides, &[])).unwrap();
    let all = stages(&deck, true);
    measure("morph of 100 shapes and 1,000 words", 40, || {
        all[0].morph(&all[1], MorphBy::Word)
    });
}
