//! Fixtures for `blood/slide_layout`, see [`super`]. The slides and charts are in the folder `source` next to them.

use super::pictures::pixels_differ;
use super::{expect, expect_like, expect_near};

const AREA: &str = "slide_layout";

macro_rules! vector {
    ($name:literal) => {
        include_bytes!(concat!(
            "../../tests/fixtures/interop/drawing_pictures/",
            $name
        ))
    };
}

macro_rules! source {
    ($name:literal) => {
        include_str!(concat!(
            "../../tests/fixtures/interop/slide_layout/source/",
            $name
        ))
    };
}

// What draws slides is private in its modules, so this loads their files once more, with a few lines in the place of the
// editor, the effects and the stages that they name.
#[path = "../slides"]
#[allow(dead_code, unused_imports, clippy::duplicate_mod)]
mod slides {
    #[path = "chart.rs"]
    mod chart;
    #[path = "check.rs"]
    mod check;
    #[path = "deck.rs"]
    mod deck;
    #[path = "draw.rs"]
    mod draw;
    #[path = "geometry.rs"]
    mod geometry;
    #[path = "macros.rs"]
    mod macros;
    #[path = "number.rs"]
    mod number;
    #[path = "package.rs"]
    mod package;
    #[path = "paint.rs"]
    mod paint;
    #[path = "table.rs"]
    mod table;
    #[path = "text.rs"]
    mod text;
    #[path = "theme.rs"]
    mod theme;
    #[path = "themes.rs"]
    mod themes;
    #[path = "words.rs"]
    mod words;
    #[path = "xml.rs"]
    mod xml;

    mod motion {
        pub mod inherit {
            pub fn outer_id(layer: usize, id: &str) -> String {
                format!("{}:{id}", if layer == 1 { "layout" } else { "master" })
            }
        }
    }

    mod stage {
        use std::ops::Range;

        #[derive(Debug, Clone)]
        pub struct Mark {
            pub shape: String,
            pub ops: Range<usize>,
            pub paragraphs: Vec<Lines>,
        }

        #[derive(Debug, Clone)]
        pub struct Lines {
            pub paragraph: usize,
            pub ops: Range<usize>,
            pub bullet: usize,
        }
    }

    mod edit {
        use super::package::Package;
        use super::xml::XmlDoc;

        pub const THEME_TYPE: &str = "application/vnd.openxmlformats-officedocument.theme+xml";
        pub const XMLNS: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main""#;
        pub const TREE_HEAD: &str = r#"<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr>"#;

        pub fn to_emu(points: f32) -> String {
            format!("{:.0}", f64::from(points) * 12_700.0)
        }

        pub fn part_with(
            package: &mut Package,
            part: &str,
            kind: &str,
            source: &str,
        ) -> Result<(), String> {
            package.put_xml(part, XmlDoc::parse(source)?);
            package.set_content_type(part, kind)
        }
    }

    pub fn new_extension(old: &str) -> Option<&'static str> {
        crate::slides::new_extension(old)
    }

    fn emu(raw: &str) -> f32 {
        let raw = raw.trim();
        let (number, unit) = raw.split_at(
            raw.find(|c: char| c.is_ascii_alphabetic())
                .unwrap_or(raw.len()),
        );
        let points = match unit {
            "" => 1.0 / 12_700.0,
            "in" => 72.0,
            "cm" => 72.0 / 2.54,
            "mm" => 72.0 / 25.4,
            "pc" | "pi" => 12.0,
            _ => 1.0,
        };
        let value = number.trim().parse().unwrap_or(0.0) * points;
        if f64::is_finite(value) {
            value.clamp(-1e6, 1e6) as f32
        } else {
            0.0
        }
    }

    mod fixtures {
        use std::collections::BTreeMap;
        use std::io::{Cursor, Read, Write};

        use serde_json::{Map, Value, json};
        use tiny_skia::PathSegment;
        use zip::write::SimpleFileOptions;

        use super::super::{AREA, expect, expect_like, expect_near, pixels_differ};
        use super::check::check;
        use super::deck::Deck;
        use super::draw::{DrawOptions, DrawnSlide, ShapeBox, draw_slide};
        use super::paint::Shared;
        use super::words::WordsOf;
        use crate::render::{
            Color, Fill, GradientStop, LineCap, LineJoin, Op, Path, RasterOptions, RasterPage,
            Rect, encode_png, rasterize,
        };

        const FONT: &str = "Noto Sans";
        const SLIDES: [(&str, &str); 12] = [
            ("fills", source!("fills.xml")),
            ("pictures", source!("pictures.xml")),
            ("vectors", source!("vectors.xml")),
            ("lines", source!("lines.xml")),
            ("effects", source!("effects.xml")),
            ("texts", source!("texts.xml")),
            ("paragraphs", source!("paragraphs.xml")),
            ("groups", source!("groups.xml")),
            ("tables", source!("tables.xml")),
            ("placeholders", source!("placeholders.xml")),
            ("checks", source!("checks.xml")),
            ("empty", ""),
        ];
        /// Pictures made of shapes, which the comparison of `drawing_pictures` wrote.
        const VECTORS: [(&str, &[u8]); 5] = [
            ("shapes.emf", vector!("emf-shapes.emf")),
            ("shapes.wmf", vector!("wmf-shapes.wmf")),
            ("shapes.pict", vector!("pict-shapes.pict")),
            ("shapes.svg", vector!("svg-shapes.svg")),
            ("broken.svg", b"<svg"),
        ];
        const CHARTS: &str = source!("charts.json");
        const OFFICE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

        type Parts = BTreeMap<String, Vec<u8>>;

        fn unpack(bytes: &[u8]) -> Parts {
            let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).expect("an archive");
            (0..archive.len())
                .map(|i| {
                    let mut file = archive.by_index(i).expect("a part");
                    let mut content = Vec::new();
                    file.read_to_end(&mut content).expect("bytes");
                    let name = file.name().expect("a name").into_owned();
                    (name, content)
                })
                .collect()
        }

        fn pack(parts: &Parts) -> Vec<u8> {
            let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
            for (name, content) in parts {
                writer
                    .start_file(name.as_str(), SimpleFileOptions::default())
                    .expect("a part");
                writer.write_all(content).expect("bytes");
            }
            writer.finish().expect("an archive").into_inner()
        }

        /// The same file on every day and on every computer: it doesn't say when it was made, and all of its text is in
        /// the font that comes with both sides. Symbols and other scripts would come from the fonts of the computer.
        fn settled(bytes: &[u8]) -> Parts {
            let mut parts = unpack(bytes);
            for (name, content) in &mut parts {
                if name == "docProps/core.xml" {
                    *content = br#"<cp:coreProperties xmlns:cp="cp"/>"#.to_vec();
                } else if name.ends_with(".xml") {
                    *content =
                        in_one_font(std::str::from_utf8(content).expect("text")).into_bytes();
                }
            }
            parts
        }

        fn in_one_font(source: &str) -> String {
            const NAMED: &str = "typeface=\"";
            let mut pieces = source.split(NAMED);
            let mut out = pieces.next().unwrap_or_default().to_owned();
            for piece in pieces {
                let (family, rest) = piece.split_once('"').expect("a font");
                let keeps = family.is_empty() || family.starts_with('+');
                let family = if keeps { family } else { FONT };
                out.push_str(&format!("{NAMED}{family}\"{rest}"));
            }
            out
        }

        fn photo(width: u32, height: u32) -> RasterPage {
            let rgba = (0..height).flat_map(|y| {
                (0..width).flat_map(move |x| {
                    [
                        (x * 255 / width) as u8,
                        (y * 255 / height) as u8,
                        if (x / 4 + y / 4) % 2 == 0 { 200 } else { 40 },
                        if x < 4 && y < 4 { 90 } else { 255 },
                    ]
                })
            });
            RasterPage {
                width,
                height,
                rgba: rgba.collect(),
            }
        }

        /// Adds before the end of an element, which has to be there once.
        fn add_to(parts: &mut Parts, part: &str, end: &str, more: &str) {
            let source = String::from_utf8(parts[part].clone()).expect("text");
            assert_eq!(source.matches(end).count(), 1, "{part}: {end}");
            let source = source.replace(end, &format!("{more}{end}"));
            parts.insert(part.to_owned(), source.into_bytes());
        }

        fn relations(list: &[(&str, &str, &str)]) -> Vec<u8> {
            let mut out = String::from(
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
            );
            for (id, kind, target) in list {
                let mode = if target.contains("://") {
                    r#" TargetMode="External""#
                } else {
                    ""
                };
                let kind = if kind.contains("://") {
                    (*kind).to_owned()
                } else {
                    format!("{OFFICE}/{kind}")
                };
                out.push_str(&format!(
                    r#"<Relationship Id="{id}" Type="{kind}" Target="{target}"{mode}/>"#
                ));
            }
            out.push_str("</Relationships>");
            out.into_bytes()
        }

        /// A deck of the slides in `source`, with a slide for each of its charts.
        fn drawings() -> Vec<u8> {
            const KINDS: &str = "application/vnd.openxmlformats-officedocument";
            let spec = json!({ "title": "Drawings", "slides": [{ "layout": "content", "title": "First", "body": ["A point"] }] });
            let deck =
                crate::slides::create(spec.as_object().expect("fields"), &Default::default());
            let mut parts = settled(&deck.expect("a deck").0.save().expect("bytes"));
            parts.insert(
                "ppt/media/image1.png".into(),
                encode_png(&photo(48, 32)).expect("a picture"),
            );
            let mut jpeg = Vec::new();
            let pixels: Vec<u8> = photo(40, 40)
                .rgba
                .chunks(4)
                .flat_map(|p| [p[0], p[1], 128])
                .collect();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 95)
                .encode(&pixels, 40, 40, image::ExtendedColorType::Rgb8)
                .expect("a picture");
            parts.insert("ppt/media/image2.jpg".into(), jpeg);
            parts.insert(
                "ppt/media/broken.png".into(),
                b"\x89PNG\r\n\x1a\nno".to_vec(),
            );
            parts.insert(
                "ppt/diagrams/drawing1.xml".into(),
                in_one_font(source!("diagram.xml")).into_bytes(),
            );
            parts.insert(
                "ppt/diagrams/data1.xml".into(),
                source!("diagram_data.xml").as_bytes().to_vec(),
            );

            for (name, bytes) in VECTORS {
                parts.insert(format!("ppt/media/{name}"), bytes.to_vec());
            }
            let charts: Map<String, Value> = serde_json::from_str(CHARTS).expect("charts");
            let mut types = r#"<Default Extension="jpg" ContentType="image/jpeg"/>"#.to_owned();
            for (end, kind) in [
                ("emf", "x-emf"),
                ("wmf", "x-wmf"),
                ("pict", "pict"),
                ("svg", "svg+xml"),
            ] {
                types.push_str(&format!(
                    r#"<Default Extension="{end}" ContentType="image/{kind}"/>"#
                ));
            }
            if !String::from_utf8_lossy(&parts["[Content_Types].xml"]).contains("Extension=\"png\"")
            {
                types.push_str(r#"<Default Extension="png" ContentType="image/png"/>"#);
            }
            let (mut list, mut links) = (String::new(), String::new());
            let mut slides: Vec<(String, String, Option<String>)> = SLIDES
                .iter()
                .map(|(name, shapes)| ((*name).to_owned(), (*shapes).to_owned(), None))
                .collect();
            for (name, chart) in &charts {
                let part = format!("ppt/charts/{name}.xml");
                let source = in_one_font(chart.as_str().expect("XML"));
                parts.insert(part.clone(), source.into_bytes());
                types.push_str(&format!(
                    r#"<Override PartName="/{part}" ContentType="{KINDS}.drawingml.chart+xml"/>"#
                ));
                let frame = format!(
                    r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="2" name="{name}"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="254000" y="254000"/><a:ext cx="5080000" cy="3175000"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" r:id="rIdChart"/></a:graphicData></a:graphic></p:graphicFrame>"#
                );
                slides.push((
                    format!("chart_{name}"),
                    frame,
                    Some(format!("../charts/{name}.xml")),
                ));
            }
            for (i, (name, shapes, chart)) in slides.iter().enumerate() {
                let part = format!("ppt/slides/{name}.xml");
                let source = format!(
                    "<p:sld {}><p:cSld><p:spTree>{}{}</p:spTree></p:cSld></p:sld>",
                    super::edit::XMLNS,
                    super::edit::TREE_HEAD,
                    in_one_font(shapes)
                );
                parts.insert(part.clone(), source.into_bytes());
                let layout = if name == "placeholders" {
                    "slideLayout3"
                } else {
                    "slideLayout7"
                };
                let layout = format!("../slideLayouts/{layout}.xml");
                let mut to = vec![
                    ("rId1", "slideLayout", layout.as_str()),
                    ("rIdPng", "image", "../media/image1.png"),
                    ("rIdJpg", "image", "../media/image2.jpg"),
                    ("rIdBroken", "image", "../media/broken.png"),
                    ("rIdEmf", "image", "../media/shapes.emf"),
                    ("rIdWmf", "image", "../media/shapes.wmf"),
                    ("rIdPict", "image", "../media/shapes.pict"),
                    ("rIdSvg", "image", "../media/shapes.svg"),
                    ("rIdBadSvg", "image", "../media/broken.svg"),
                    ("rIdMissing", "image", "../media/nowhere.png"),
                    ("rIdLink", "hyperlink", "https://example.com/a"),
                    ("rIdDgm", "diagramData", "../diagrams/data1.xml"),
                    (
                        "rIdDrawing",
                        "http://schemas.microsoft.com/office/2007/relationships/diagramDrawing",
                        "../diagrams/drawing1.xml",
                    ),
                ];
                if let Some(chart) = chart {
                    to.push(("rIdChart", "chart", chart));
                }
                parts.insert(format!("ppt/slides/_rels/{name}.xml.rels"), relations(&to));
                types.push_str(&format!(r#"<Override PartName="/{part}" ContentType="{KINDS}.presentationml.slide+xml"/>"#));
                list.push_str(&format!(r#"<p:sldId id="{}" r:id="rIdMade{i}"/>"#, 600 + i));
                links.push_str(&format!(r#"<Relationship Id="rIdMade{i}" Type="{OFFICE}/slide" Target="slides/{name}.xml"/>"#));
            }
            add_to(&mut parts, "[Content_Types].xml", "</Types>", &types);
            add_to(&mut parts, "ppt/presentation.xml", "</p:sldIdLst>", &list);
            add_to(
                &mut parts,
                "ppt/_rels/presentation.xml.rels",
                "</Relationships>",
                &links,
            );
            pack(&parts)
        }

        /// A deck that the tools make, with every layout.
        fn made_by_tools(theme: &str, size: &str) -> Vec<u8> {
            let spec = json!({ "title": "Plans", "theme": theme, "size": size, "slide_numbers": true, "footer": "For the board", "slides": [
                { "layout": "title", "title": "A plan for the next year", "subtitle": "For the board" },
                { "layout": "section", "title": "Where we are" },
                { "title": "Points", "body": ["One", { "text": "Two", "level": 2 }, "A longer point that goes on until it needs a second line of the box, which it does about here"], "notes": "Say hello" },
                { "layout": "two_columns", "title": "Both", "left": { "heading": "A", "body": ["x"] }, "right": { "heading": "B", "body": "y" } },
                { "layout": "chart", "title": "Trend", "chart": { "type": "line", "categories": ["a", "b", "c"], "series": [{ "name": "S", "values": [1, 2.5, 2] }, { "name": "T", "values": [3, 1.5, 4] }] } },
                { "layout": "chart", "title": "Shares", "chart": { "type": "pie", "categories": ["a", "b", "c"], "series": [{ "name": "S", "values": [1, 2.5, 2] }] } },
                { "layout": "chart", "title": "Bars", "chart": { "type": "bar", "categories": ["a", "b", "c"], "series": [{ "name": "S", "values": [1, 2.5, 2] }] } },
                { "layout": "table", "title": "Costs", "table": [["Item", "Cost"], ["Rent", 10], ["Something with a long name", 2000.5]] },
                { "layout": "picture", "title": "Site", "picture": "photo.png" },
                { "layout": "big_number", "title": "Growth", "number": "42%", "body": "since May" },
                { "layout": "quote", "quote": "It works.", "source": "A user" },
                { "layout": "closing", "title": "Thanks" },
            ] });
            let picture = encode_png(&photo(60, 40)).expect("a picture");
            let files = [("photo.png".to_owned(), picture)].into_iter().collect();
            let made = crate::slides::create(spec.as_object().expect("fields"), &files);
            pack(&settled(&made.expect("a deck").0.save().expect("bytes")))
        }

        /// Few enough digits to be the same in 32 and 64 bits.
        fn round(v: f32) -> Value {
            let v = (f64::from(v) * 100.0).round() / 100.0;
            if v.fract() == 0.0 && v.abs() < 1e15 {
                json!(v as i64)
            } else {
                json!(v)
            }
        }

        fn numbers(all: &[f32]) -> Value {
            all.iter().map(|v| round(*v)).collect()
        }

        fn color(c: Color) -> Value {
            json!(format!("{:02x}{:02x}{:02x}{:02x}", c.r, c.g, c.b, c.a))
        }

        fn maybe(c: Option<Color>) -> Value {
            c.map_or(Value::Null, color)
        }

        fn rect(r: Rect) -> Value {
            numbers(&[r.x, r.y, r.w, r.h])
        }

        /// The box, the length and the area of a path, as curves can be made of different pieces.
        fn path(path: &Path) -> Value {
            const PIECES: usize = 16;
            let mut points: Vec<(f64, f64, bool)> = Vec::new();
            let mut start = (0.0, 0.0);
            let at = |p: tiny_skia::Point| (f64::from(p.x), f64::from(p.y));
            for segment in path.segments() {
                let from = points.last().map_or((0.0, 0.0), |p| (p.0, p.1));
                let mut curve = |controls: &[(f64, f64)]| {
                    for i in 1..=PIECES {
                        let t = i as f64 / PIECES as f64;
                        let mut all = vec![from];
                        all.extend_from_slice(controls);
                        while all.len() > 1 {
                            all = all
                                .windows(2)
                                .map(|w| {
                                    (
                                        w[0].0 + (w[1].0 - w[0].0) * t,
                                        w[0].1 + (w[1].1 - w[0].1) * t,
                                    )
                                })
                                .collect();
                        }
                        points.push((all[0].0, all[0].1, true));
                    }
                };
                match segment {
                    PathSegment::MoveTo(p) => {
                        start = at(p);
                        points.push((start.0, start.1, false));
                    }
                    PathSegment::LineTo(p) => points.push((at(p).0, at(p).1, true)),
                    PathSegment::QuadTo(a, p) => curve(&[at(a), at(p)]),
                    PathSegment::CubicTo(a, b, p) => curve(&[at(a), at(b), at(p)]),
                    PathSegment::Close => points.push((start.0, start.1, true)),
                }
            }
            let (mut length, mut area) = (0.0, 0.0);
            for pair in points.windows(2) {
                if pair[1].2 {
                    length += (pair[1].0 - pair[0].0).hypot(pair[1].1 - pair[0].1);
                    area += pair[0].0 * pair[1].1 - pair[1].0 * pair[0].1;
                }
            }
            let least = |f: fn(&(f64, f64, bool)) -> f64| {
                points.iter().map(f).fold(f64::INFINITY, f64::min)
            };
            let most = |f: fn(&(f64, f64, bool)) -> f64| {
                points.iter().map(f).fold(f64::NEG_INFINITY, f64::max)
            };
            let (x, y) = (least(|p| p.0), least(|p| p.1));
            numbers(&[
                x as f32,
                y as f32,
                (most(|p| p.0) - x) as f32,
                (most(|p| p.1) - y) as f32,
                length as f32,
                (area / 2.0) as f32,
            ])
        }

        fn stops(all: &[GradientStop]) -> Value {
            all.iter()
                .flat_map(|s| [round(s.offset * 100.0), color(s.color)])
                .collect()
        }

        /// The size of a picture, and its mean color in hundredths, as lossy pictures differ a little.
        fn picture(image: &crate::render::image::ImageData) -> Value {
            let pixels = (image.rgba.len() / 4) as f32;
            let mean = |c: usize| {
                image
                    .rgba
                    .iter()
                    .skip(c)
                    .step_by(4)
                    .map(|v| f64::from(*v))
                    .sum::<f64>() as f32
                    / pixels
                    / 100.0
            };
            numbers(&[
                image.width as f32,
                image.height as f32,
                mean(0),
                mean(1),
                mean(2),
                mean(3),
            ])
        }

        fn fill(fill: &Fill) -> Value {
            match fill {
                Fill::Solid(c) => color(*c),
                Fill::Linear {
                    from,
                    to,
                    stops: all,
                } => json!(["linear", numbers(&[from.0, from.1, to.0, to.1]), stops(all)]),
                Fill::Radial {
                    center,
                    radius,
                    stops: all,
                } => json!([
                    "radial",
                    numbers(&[center.0, center.1, *radius]),
                    stops(all)
                ]),
                Fill::Tile {
                    image,
                    tile,
                    smooth,
                } => json!(["tile", picture(image), rect(*tile), smooth]),
            }
        }

        fn op(op: &Op) -> Value {
            match op {
                Op::Path {
                    path: own,
                    fill: inside,
                    even_odd,
                    stroke,
                } => {
                    let stroke = stroke.as_ref().map(|s| {
                        let cap = match s.cap {
                            LineCap::Butt => "butt",
                            LineCap::Round => "round",
                            LineCap::Square => "square",
                        };
                        let join = match s.join {
                            LineJoin::Round => "round",
                            LineJoin::Bevel => "bevel",
                            _ => "miter",
                        };
                        json!([color(s.color), round(s.width), numbers(&s.dash), cap, join])
                    });
                    json!([
                        "path",
                        path(own),
                        inside.as_ref().map(fill),
                        even_odd,
                        stroke
                    ])
                }
                Op::Glyphs(run) => {
                    let sum: f32 = run.glyphs.iter().map(|g| g.x).sum();
                    let ids: u32 = run.glyphs.iter().map(|g| g.id).sum();
                    json!([
                        "text",
                        run.text,
                        color(run.color),
                        numbers(&[run.size, run.x, run.y, run.width]),
                        run.glyphs.len(),
                        ids,
                        round(sum / run.glyphs.len().max(1) as f32)
                    ])
                }
                Op::Image {
                    image,
                    rect: at,
                    crop,
                    opacity,
                } => json!([
                    "picture",
                    picture(image),
                    rect(*at),
                    crop.map(rect),
                    round(*opacity)
                ]),
                Op::Group {
                    transform: t,
                    clip,
                    opacity,
                    ops: all,
                } => json!([
                    "group",
                    numbers(&[
                        t.sx * 100.0,
                        t.ky * 100.0,
                        t.kx * 100.0,
                        t.sy * 100.0,
                        t.tx,
                        t.ty
                    ]),
                    clip.as_ref().map(path),
                    round(*opacity),
                    ops(all)
                ]),
                Op::Shadow {
                    ops: all,
                    color: own,
                    offset,
                    blur,
                } => json!([
                    "shadow",
                    color(*own),
                    numbers(&[offset.0, offset.1, *blur]),
                    ops(all)
                ]),
                Op::Link { rect: at, url } => json!(["link", rect(*at), url]),
            }
        }

        fn ops(all: &[Op]) -> Value {
            all.iter().map(op).collect()
        }

        fn shape(s: &ShapeBox) -> Value {
            let text = s.text.as_ref().map(|t| {
                json!([
                    numbers(&[t.height, t.room, t.width, t.width_room]),
                    t.lines,
                    round(t.smallest),
                    maybe(t.color),
                    t.is_empty,
                    rect(t.area)
                ])
            });
            let grid = s
                .grid
                .as_ref()
                .map(|(c, r)| json!([numbers(c), numbers(r)]));
            json!([
                s.id,
                s.name,
                s.kind,
                s.placeholder.is_some(),
                rect(s.rect),
                round(s.rotation),
                s.flip.0,
                s.flip.1,
                s.parent,
                maybe(s.fill),
                s.has_line,
                text,
                grid,
                s.merged
            ])
        }

        fn slide(drawn: &DrawnSlide, notes: Vec<String>) -> Value {
            let marks: Vec<Value> = drawn
                .marks
                .iter()
                .map(|m| {
                    let lines: Vec<Value> = m
                        .paragraphs
                        .iter()
                        .map(|l| json!([l.paragraph, l.ops.start, l.ops.end, l.bullet]))
                        .collect();
                    json!([m.shape, m.ops.start, m.ops.end, lines])
                })
                .collect();
            json!({
                "size": numbers(&[drawn.page.width, drawn.page.height]),
                "background": color(drawn.background),
                "ops": ops(&drawn.page.ops),
                "shapes": drawn.shapes.iter().map(shape).collect::<Value>(),
                "outer": drawn.outer.iter().map(shape).collect::<Value>(),
                "marks": marks,
                "notes": notes,
                "issues": check(drawn).iter().map(|i| i.to_json()).collect::<Value>(),
            })
        }

        /// Draws all slides, one to a line.
        fn drawn(deck: &Deck, options: &DrawOptions) -> String {
            let mut lines = Vec::new();
            for (i, own) in deck.slides().expect("slides").iter().enumerate() {
                let chain = deck.chain(&own.part).expect("a slide");
                let shared = Shared::default();
                let made = draw_slide(deck, &chain, &shared, i + 1, options.clone());
                let made = slide(&made, shared.take_notes());
                lines.push(format!("{}: {made}", Value::from(own.part.as_str())));
            }
            format!("{{\n{}\n}}\n", lines.join(",\n"))
        }

        fn compare(name: &str, bytes: &[u8]) -> Deck {
            expect(AREA, &format!("{name}.pptx"), bytes);
            let deck = Deck::open(bytes).expect("a deck");
            // They are rounded to a hundredth, which can go either way.
            let made = drawn(&deck, &DrawOptions::default());
            expect_near(AREA, &format!("{name}.json"), &made, 0.0, 0.0101);
            deck
        }

        #[test]
        fn all_kinds_of_drawings() {
            let deck = compare("drawings", &drawings());
            // As an editor draws them, with prompts and without the words that it shows itself.
            let options = DrawOptions {
                prompts: true,
                words: Some(WordsOf {
                    shape: "2".into(),
                    cell: None,
                    hide: true,
                }),
            };
            let mut lines = Vec::new();
            for name in ["placeholders", "texts", "checks"] {
                let chain = deck
                    .chain(&format!("ppt/slides/{name}.xml"))
                    .expect("a slide");
                let shared = Shared::default();
                let made = draw_slide(&deck, &chain, &shared, 7, options.clone());
                lines.push(format!("\"{name}\": {}", slide(&made, shared.take_notes())));
            }
            let made = format!("{{\n{}\n}}\n", lines.join(",\n"));
            expect_near(AREA, "editor.json", &made, 0.0, 0.0101);

            // Small pictures of some slides.
            for name in [
                "fills",
                "vectors",
                "lines",
                "effects",
                "texts",
                "tables",
                "groups",
                "chart_lines_markers",
                "chart_pie_labels",
            ] {
                let chain = deck
                    .chain(&format!("ppt/slides/{name}.xml"))
                    .expect("a slide");
                let page =
                    draw_slide(&deck, &chain, &Shared::default(), 1, DrawOptions::default()).page;
                let options = RasterOptions {
                    scale: 0.5,
                    ..RasterOptions::default()
                };
                let png =
                    encode_png(&rasterize(&page, options).expect("pixels")).expect("a picture");
                expect_like(AREA, &format!("pixels/{name}.png"), &png, pixels_differ);
            }
        }

        #[test]
        fn decks_by_tools() {
            let themes = crate::slides::THEMES;
            compare("tools_first", &made_by_tools(themes[0].0, "16:9"));
            compare(
                "tools_last",
                &made_by_tools(themes[themes.len() - 1].0, "4:3"),
            );
        }

        /// The decks of `blood/slide_layout/src/benches.blood`.
        struct Speed {
            seed: u64,
            deck: Deck,
            slides: Vec<String>,
        }

        impl Speed {
            fn next(&mut self) -> u64 {
                self.seed = self.seed * 48271 % 2147483647;
                self.seed
            }

            fn words(&mut self, count: usize) -> String {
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
                let all: Vec<&str> = (0..count)
                    .map(|_| WORDS[self.next() as usize % 12])
                    .collect();
                all.join(" ")
            }

            fn xfrm(x: u64, y: u64, w: u64, h: u64) -> String {
                let [x, y, w, h] = [x, y, w, h].map(|v| v * 12700);
                format!(r#"<a:xfrm><a:off x="{x}" y="{y}"/><a:ext cx="{w}" cy="{h}"/></a:xfrm>"#)
            }

            fn shape(id: u64, xfrm: &str, look: &str, body: &str) -> String {
                format!(
                    r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="Shape {id}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr>{xfrm}<a:prstGeom prst="roundRect"><a:avLst/></a:prstGeom>{look}</p:spPr><p:txBody><a:bodyPr/>{body}</p:txBody></p:sp>"#
                )
            }

            fn text(size: u64, text: &str) -> String {
                format!(
                    r#"<a:p><a:r><a:rPr sz="{}"/><a:t>{text}</a:t></a:r></a:p>"#,
                    size * 100
                )
            }

            fn frame(kind: &str, content: &str) -> String {
                let xfrm = Self::xfrm(20, 20, 900, 480).replace("a:xfrm", "p:xfrm");
                format!(
                    r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="7" name="F"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr>{xfrm}<a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/{kind}">{content}</a:graphicData></a:graphic></p:graphicFrame>"#
                )
            }

            /// Slides with these shapes, and a small one at the end of each that changes.
            fn finish(mut self, more: Vec<(&str, &str, Vec<u8>)>) -> Vec<u8> {
                let mut parts = unpack(&self.deck.save().expect("bytes"));
                let last = Self::shape(
                    9999,
                    &Self::xfrm(900, 500, 50, 30),
                    "",
                    &Self::text(12, "0"),
                );
                let (mut list, mut links, mut types) =
                    (String::new(), String::new(), String::new());
                for (i, shapes) in std::mem::take(&mut self.slides).iter().enumerate() {
                    let name = format!("made{i}");
                    let source = format!(
                        "<p:sld {}><p:cSld><p:spTree>{}{shapes}{last}</p:spTree></p:cSld></p:sld>",
                        super::edit::XMLNS,
                        super::edit::TREE_HEAD
                    );
                    parts.insert(format!("ppt/slides/{name}.xml"), source.into_bytes());
                    let mut to = vec![(
                        "rId1",
                        "slideLayout",
                        "../slideLayouts/slideLayout7.xml".to_owned(),
                    )];
                    to.extend(
                        more.iter()
                            .map(|(kind, name, _)| ("rId2", *kind, format!("/{name}"))),
                    );
                    let to: Vec<_> = to.iter().map(|(a, b, c)| (*a, *b, c.as_str())).collect();
                    parts.insert(format!("ppt/slides/_rels/{name}.xml.rels"), relations(&to));
                    types.push_str(&format!(r#"<Override PartName="/ppt/slides/{name}.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>"#));
                    list.push_str(&format!(r#"<p:sldId id="{}" r:id="rIdMade{i}"/>"#, 600 + i));
                    links.push_str(&format!(r#"<Relationship Id="rIdMade{i}" Type="{OFFICE}/slide" Target="slides/{name}.xml"/>"#));
                }
                for (_, name, bytes) in more {
                    parts.insert(name.into(), bytes);
                }
                add_to(&mut parts, "[Content_Types].xml", "</Types>", &types);
                add_to(
                    &mut parts,
                    "ppt/_rels/presentation.xml.rels",
                    "</Relationships>",
                    &links,
                );
                let main = String::from_utf8(parts["ppt/presentation.xml"].clone()).expect("text");
                let (head, rest) = main.split_once("<p:sldIdLst>").expect("slides");
                let (_, tail) = rest.split_once("</p:sldIdLst>").expect("slides");
                parts.insert(
                    "ppt/presentation.xml".into(),
                    format!("{head}<p:sldIdLst>{list}</p:sldIdLst>{tail}").into_bytes(),
                );
                pack(&parts)
            }
        }

        /// Prints how long the slides take that `blood bench -k slide_layout` draws:
        /// `cargo test --release -p cowork-office --lib slide_layout::slides::fixtures::speed -- --ignored --nocapture`.
        #[test]
        #[ignore = "only measures"]
        fn speed() {
            use Speed as S;
            let make = || {
                let spec = json!({ "title": "Speed", "slides": [{ "layout": "blank" }] });
                let deck =
                    crate::slides::create(spec.as_object().expect("fields"), &Default::default());
                let bytes = pack(&settled(&deck.expect("a deck").0.save().expect("bytes")));
                S {
                    seed: 7,
                    deck: Deck::open(&bytes).expect("a deck"),
                    slides: Vec::new(),
                }
            };
            let mut all: Vec<(&str, Vec<u8>)> = Vec::new();

            let mut s = make();
            let boxes = (0..8).map(|i| {
                let body: String = (0..10).map(|_| S::text(7, &s.words(40))).collect();
                S::shape(
                    10 + i,
                    &S::xfrm(10 + i % 4 * 235, 10 + i / 4 * 260, 230, 250),
                    "",
                    &body,
                )
            });
            let boxes = boxes.collect();
            s.slides = vec![boxes];
            all.push(("text", s.finish(Vec::new())));

            let mut s = make();
            let mut rows = String::new();
            for _ in 0..50 {
                rows.push_str("<a:tr h=\"100000\">");
                for _ in 0..20 {
                    rows.push_str(&format!(
                        "<a:tc><a:txBody><a:bodyPr/><a:lstStyle/>{}</a:txBody><a:tcPr/></a:tc>",
                        S::text(6, &s.words(2))
                    ));
                }
                rows.push_str("</a:tr>");
            }
            let grid = "<a:gridCol w=\"571500\"/>".repeat(20);
            s.slides = vec![S::frame(
                "table",
                &format!(
                    "<a:tbl><a:tblPr firstRow=\"1\" bandRow=\"1\"/><a:tblGrid>{grid}</a:tblGrid>{rows}</a:tbl>"
                ),
            )];
            all.push(("table", s.finish(Vec::new())));

            let mut s = make();
            let mut series = String::new();
            for n in 0..5 {
                let points: String = (0..1000)
                    .map(|i| format!("<c:pt idx=\"{i}\"><c:v>{}</c:v></c:pt>", s.next() % 1000))
                    .collect();
                series.push_str(&format!(r#"<c:ser><c:idx val="{n}"/><c:order val="{n}"/><c:tx><c:v>Series {n}</c:v></c:tx><c:marker><c:symbol val="none"/></c:marker><c:val><c:numRef><c:numCache><c:formatCode>General</c:formatCode><c:ptCount val="1000"/>{points}</c:numCache></c:numRef></c:val></c:ser>"#));
            }
            let chart = format!(
                r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><c:chart><c:plotArea><c:lineChart><c:grouping val="standard"/>{series}<c:axId val="1"/><c:axId val="2"/></c:lineChart><c:catAx><c:axId val="1"/><c:crossAx val="2"/></c:catAx><c:valAx><c:axId val="2"/><c:majorGridlines/><c:crossAx val="1"/></c:valAx></c:plotArea><c:legend><c:legendPos val="r"/></c:legend></c:chart></c:chartSpace>"#
            );
            s.slides = vec![S::frame(
                "chart",
                r#"<c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" r:id="rId2"/>"#,
            )];
            all.push((
                "chart",
                s.finish(vec![("chart", "ppt/charts/chart1.xml", chart.into_bytes())]),
            ));

            let mut s = make();
            let look = r#"<a:solidFill><a:schemeClr val="accent1"/></a:solidFill><a:ln w="12700"><a:solidFill><a:schemeClr val="tx1"/></a:solidFill></a:ln>"#;
            let shapes = (0..1000).map(|i| {
                S::shape(
                    10 + i,
                    &S::xfrm(i % 40 * 24, i / 40 * 20, 22, 18),
                    look,
                    &S::text(6, &i.to_string()),
                )
            });
            s.slides = vec![shapes.collect()];
            all.push(("shapes", s.finish(Vec::new())));

            let mut s = make();
            let mut rgba = Vec::with_capacity(4000 * 3000 * 4);
            for y in 0..3000u64 {
                for x in 0..4000u64 {
                    if x % 8 == 0 {
                        s.next();
                    }
                    rgba.extend(
                        [x * 255 / 4000, y * 255 / 3000, s.seed % 64, 255].map(|v| v as u8),
                    );
                }
            }
            let png = encode_png(&RasterPage {
                width: 4000,
                height: 3000,
                rgba,
            })
            .expect("a picture");
            let look = r#"<a:blipFill><a:blip r:embed="rId2"/><a:stretch><a:fillRect/></a:stretch></a:blipFill>"#;
            s.slides = vec![S::shape(10, &S::xfrm(10, 10, 600, 450), look, "<a:p/>")];
            all.push((
                "picture",
                s.finish(vec![("image", "ppt/media/image9.png", png)]),
            ));

            let mut s = make();
            for _ in 0..200 {
                let body: String = (0..6).map(|_| S::text(18, &s.words(14))).collect();
                let title = S::shape(10, &S::xfrm(40, 20, 880, 60), "", &S::text(32, &s.words(4)));
                let look = r#"<a:solidFill><a:schemeClr val="accent2"/></a:solidFill>"#;
                let side = S::shape(
                    12,
                    &S::xfrm(660, 100, 260, 200),
                    look,
                    &S::text(14, &s.words(6)),
                );
                let body = S::shape(11, &S::xfrm(40, 100, 600, 400), "", &body);
                s.slides.push(format!("{title}{body}{side}"));
            }
            all.push(("long_deck", s.finish(Vec::new())));

            fn change(e: &mut super::xml::Element, text: &str) -> bool {
                if e.is("t") {
                    e.set_text(text);
                    return true;
                }
                e.children.iter_mut().rev().any(|n| match n {
                    super::xml::Node::Element(e) => change(e, text),
                    _ => false,
                })
            }
            for (name, bytes) in all {
                // As `Deck::draw` does it, with nothing known of pictures at the start.
                let draw = |deck: &Deck| -> usize {
                    let shared = &Shared::default();
                    let slides = deck.slides().expect("slides");
                    slides
                        .iter()
                        .map(|s| {
                            draw_slide(
                                deck,
                                &deck.chain(&s.part).expect("a slide"),
                                shared,
                                1,
                                DrawOptions::default(),
                            )
                            .page
                            .ops
                            .len()
                        })
                        .sum()
                };
                let time = |run: &mut dyn FnMut()| {
                    let mut all: Vec<_> = (0..15)
                        .map(|_| {
                            let start = std::time::Instant::now();
                            run();
                            start.elapsed()
                        })
                        .collect();
                    all.sort_unstable();
                    all[7]
                };
                let first = time(&mut || assert!(draw(&Deck::open(&bytes).expect("a deck")) > 0));
                let mut deck = Deck::open(&bytes).expect("a deck");
                let part = deck.slides().expect("slides")[0].part.clone();
                draw(&deck);
                let mut count = 0;
                let again = time(&mut || {
                    count += 1;
                    assert!(change(
                        &mut deck.package.edit(&part).expect("a slide").root,
                        &count.to_string()
                    ));
                    draw(&deck);
                });
                println!("{name}: {first:?}, again {again:?}");
            }
        }
    }
}
