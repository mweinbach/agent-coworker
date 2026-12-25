//! Fixtures for `blood/slide_files`, see [`super`]. Their sources are in the folder `source` next to them.

use super::{expect, expect_json};

const AREA: &str = "slide_files";

// What reads slides is private in its modules, so this loads their files once more, with a few lines in the place of the
// editor, the effects and the stages that they name.
#[path = "../slides"]
#[allow(dead_code, unused_imports, clippy::duplicate_mod)]
mod slides {
    #[path = "chart.rs"]
    mod chart;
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
                format!("{layer}:{id}")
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
        use serde_json::{Map, Value, json};
        use tiny_skia::PathSegment;

        use super::super::{AREA, expect, expect_json};
        use super::chart::{self, Chart, data_table};
        use super::deck::{Chain, Deck, Placeholder, shape_tree, slide_text, slide_title};
        use super::draw::{DrawOptions, draw_slide, text_settings};
        use super::edit::part_with;
        use super::geometry::{Geometry, Shade, custom, preset, preset_names};
        use super::number::format_number;
        use super::package::Package;
        use super::paint::{Ctx, Focus, Line, Paint, Shared};
        use super::text::{BodyProps, Bullet, Levels, ParaProps, RunProps, Spacing};
        use super::themes::{DESIGNS, blank};
        use super::words::{Look, Words, WordsOf};
        use super::xml::{Element, snippet};
        use crate::render::fonts::FontBook;
        use crate::render::{Color, Fill, Op, Path, Rect};

        const THEME: &str =
            include_str!("../../tests/fixtures/interop/slide_files/source/theme.xml");
        const MASTER: &str =
            include_str!("../../tests/fixtures/interop/slide_files/source/master.xml");
        const LAYOUT: &str =
            include_str!("../../tests/fixtures/interop/slide_files/source/layout.xml");
        const TEXT: &str = include_str!("../../tests/fixtures/interop/slide_files/source/text.xml");
        const SHAPES: &str =
            include_str!("../../tests/fixtures/interop/slide_files/source/shapes.xml");
        const TABLES: &str =
            include_str!("../../tests/fixtures/interop/slide_files/source/tables.xml");
        const TABLE_STYLES: &str =
            include_str!("../../tests/fixtures/interop/slide_files/source/table_styles.xml");
        const CHARTS: &str =
            include_str!("../../tests/fixtures/interop/slide_files/source/charts.json");
        const SLIDES: [(&str, &str); 3] = [("text", TEXT), ("shapes", SHAPES), ("tables", TABLES)];

        /// Enough digits to compare, and few enough to be the same in 32 and 64 bits.
        fn round(v: f32) -> f64 {
            let v = (f64::from(v) * 1000.0).round() / 1000.0;
            if v == 0.0 { 0.0 } else { v }
        }

        fn color(c: Color) -> Value {
            json!(format!("{:02x}{:02x}{:02x}{:02x}", c.r, c.g, c.b, c.a))
        }

        fn maybe(c: Option<Color>) -> Value {
            c.map_or(Value::Null, color)
        }

        fn rect(r: Rect) -> Value {
            json!([round(r.x), round(r.y), round(r.w), round(r.h)])
        }

        fn path(path: &Path) -> Value {
            let mut out = Vec::new();
            for segment in path.segments() {
                let (name, points) = match segment {
                    PathSegment::MoveTo(p) => ("M", vec![p]),
                    PathSegment::LineTo(p) => ("L", vec![p]),
                    PathSegment::QuadTo(a, p) => ("Q", vec![a, p]),
                    PathSegment::CubicTo(a, b, p) => ("C", vec![a, b, p]),
                    PathSegment::Close => ("Z", vec![]),
                };
                out.push(name.to_owned());
                for p in points {
                    out.extend([p.x, p.y].map(|v| ((v * 10.0).round() / 10.0).to_string()));
                }
            }
            json!(out.join(" "))
        }

        fn geometry(g: &Geometry) -> Value {
            let outlines: Vec<Value> = g
                .outlines
                .iter()
                .map(|o| {
                    let shade = match o.shade {
                        Shade::Normal => "normal",
                        Shade::None => "none",
                        Shade::Lighten => "lighten",
                        Shade::LightenLess => "lightenLess",
                        Shade::Darken => "darken",
                        Shade::DarkenLess => "darkenLess",
                    };
                    json!([path(&o.path), shade, o.stroke])
                })
                .collect();
            json!({ "outlines": outlines, "text": g.text.map(rect) })
        }

        #[test]
        fn presets() {
            let adjusts: Vec<(String, f64)> = [
                ("adj", 30_000.0),
                ("adj1", 21_000.0),
                ("adj2", 36_000.0),
                ("adj3", 17_000.0),
                ("adj4", 42_000.0),
                ("adj5", 23_000.0),
                ("adj6", -12_000.0),
                ("adj7", 61_000.0),
                ("adj8", 9_000.0),
            ]
            .map(|(name, value)| (name.to_owned(), value))
            .to_vec();
            let all: Map<String, Value> = preset_names()
                .into_iter()
                .map(|name| {
                    let wide = preset(name, &Vec::new(), 200.0, 80.0).expect(name);
                    let tall = preset(name, &adjusts, 60.0, 150.0).expect(name);
                    (name.to_owned(), json!([geometry(&wide), geometry(&tall)]))
                })
                .collect();
            expect(AREA, "presets.json", format!("{}\n", Value::from(all)));
        }

        #[test]
        fn custom_shapes() {
            let path =
                |inner: &str| format!(r#"<a:custGeom><a:pathLst>{inner}</a:pathLst></a:custGeom>"#);
            let point = |x: &str, y: &str| format!(r#"<a:pt x="{x}" y="{y}"/>"#);
            let start = format!("<a:moveTo>{}</a:moveTo>", point("0", "0"));
            let line = |x: &str, y: &str| format!("<a:lnTo>{}</a:lnTo>", point(x, y));
            let sources = [
                path(&format!(
                    r#"<a:path w="100" h="50">{start}{}{}<a:close/></a:path>"#,
                    line("100", "0"),
                    line("50", "50")
                )),
                path(&format!(
                    r#"<a:path w="0" h="0" fill="none">{start}{}</a:path><a:path stroke="0" fill="darkenLess">{start}{}</a:path>"#,
                    line("w", "h"),
                    line("hc", "vc")
                )),
                path(&format!(
                    r#"<a:path w="10" h="10">{start}<a:quadBezTo>{}{}</a:quadBezTo><a:cubicBezTo>{}{}{}</a:cubicBezTo><a:arcTo wR="3" hR="2" stAng="0" swAng="10800000"/><a:arcTo wR="1" hR="2" stAng="cd4" swAng="-99999999"/></a:path>"#,
                    point("5", "0"),
                    point("5", "5"),
                    point("6", "6"),
                    point("7", "2"),
                    point("8", "9")
                )),
                format!(
                    r#"<a:custGeom><a:avLst><a:gd name="a" fmla="val 25"/></a:avLst><a:gdLst><a:gd name="b" fmla="*/ w a 100"/><a:gd name="c" fmla="+- b 5 1"/><a:gd name="d" fmla="+/ b c 2"/><a:gd name="e" fmla="?: a b c"/><a:gd name="f" fmla="at2 3 4"/><a:gd name="g" fmla="cat2 10 3 4"/><a:gd name="h1" fmla="mod 3 4 12"/><a:gd name="i" fmla="pin 1 99 7"/><a:gd name="j" fmla="sat2 10 3 4"/><a:gd name="k" fmla="sin 10 cd8"/><a:gd name="l1" fmla="sqrt 49"/><a:gd name="m" fmla="tan 10 cd8"/><a:gd name="n" fmla="cos 10 3cd4"/><a:gd name="o" fmla="*/ 1 2 0"/><a:gd name="p" fmla="p"/><a:gd name="q" fmla="min 3 2"/><a:gd name="r1" fmla="max 3 2"/><a:gd name="s" fmla="abs -4"/></a:gdLst><a:rect l="b" t="c" r="r" b="b"/><a:pathLst><a:path>{start}{}{}{}{}{}{}{}{}{}</a:path></a:pathLst></a:custGeom>"#,
                    line("b", "c"),
                    line("d", "e"),
                    line("g", "h1"),
                    line("i", "j"),
                    line("k", "l1"),
                    line("m", "n"),
                    line("o", "p"),
                    line("q", "r1"),
                    line("s", "nope"),
                ),
                "<a:custGeom/>".to_owned(),
            ];
            let all: Vec<Value> = sources
                .iter()
                .map(|source| {
                    let element = snippet(source).expect("XML");
                    json!({ "source": source, "shape": geometry(&custom(&element, 120.0, 90.0)) })
                })
                .collect();
            expect_json(AREA, "custom_shapes.json", &all);
        }

        #[test]
        fn number_formats() {
            let codes = [
                "General",
                "",
                "0",
                "0.0",
                "0.00",
                "#,##0",
                "#,##0.00",
                "0%",
                "0.0%",
                "0.00E+00",
                "$#,##0",
                "\"USD\" 0.0",
                "0.0\"x\"",
                "#,##0;(#,##0)",
                "#,##0;[Red]-#,##0;\"zero\"",
                "0,",
                "0.0,,\"M\"",
                "#.##",
                "00000",
                "_(* #,##0_)",
                "\\a0",
                "[$€-407] #,##0.0",
                "@",
                "\"text\"",
                "m/d/yyyy",
                "0.0;;",
            ];
            let values = [
                0.0,
                1.0,
                -1.0,
                0.5,
                2.5,
                -0.004,
                1234.567,
                -1234.567,
                1e6,
                123_456_789.0,
                1e-7,
                1e15,
                1.5e21,
                0.1 + 0.2,
                99.995,
            ];
            let all: Vec<Value> = codes
                .iter()
                .map(|code| {
                    let made = values.map(|v| format_number(v, code));
                    json!({ "code": code, "made": made })
                })
                .collect();
            expect_json(
                AREA,
                "number_formats.json",
                &json!({ "values": values, "formats": all }),
            );
        }

        fn parts_of(deck: &Deck) -> Vec<(String, String)> {
            let mut names = deck.package.part_names();
            names.sort();
            names
                .into_iter()
                .map(|name| {
                    let bytes = deck.package.bytes(&name).expect("a part");
                    let text = String::from_utf8(bytes.to_vec()).expect("text");
                    (name, text)
                })
                .collect()
        }

        #[test]
        fn designs() {
            let mut all = Map::new();
            let mut first: Vec<(String, String)> = Vec::new();
            for design in &DESIGNS {
                let deck = blank(design, "Plans & <ideas>").expect("a deck");
                let deck = Deck::open(&deck.save().expect("bytes")).expect("a deck");
                let mut parts = parts_of(&deck);
                // The time is in there.
                for (name, text) in &mut parts {
                    if name == "docProps/core.xml" {
                        let end = text.find("<dcterms:").expect("a time");
                        text.truncate(end);
                    }
                }
                // Most parts are the same in all designs.
                let own: Map<String, Value> = parts
                    .iter()
                    .filter(|part| !first.contains(part))
                    .map(|(name, text)| (name.clone(), json!(text)))
                    .collect();
                all.insert(design.name.to_owned(), own.into());
                if first.is_empty() {
                    first = parts;
                }
            }
            expect_json(AREA, "designs.json", &all);
        }

        /// A deck of the slides in `source`, and one with all of its charts.
        fn sample() -> Deck {
            const KINDS: &str = "application/vnd.openxmlformats-officedocument.presentationml";
            const CHART: &str = "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";
            let mut package: Package = blank(&DESIGNS[0], "Sample").expect("a deck").package;
            let layout = "ppt/slideLayouts/slideLayout2.xml";
            for (part, source) in [
                ("ppt/theme/theme1.xml", THEME),
                ("ppt/slideMasters/slideMaster1.xml", MASTER),
                (layout, LAYOUT),
                ("docProps/core.xml", "<cp:coreProperties xmlns:cp=\"cp\"/>"),
            ] {
                package.put_bytes(part, source.as_bytes().to_vec());
            }
            for i in (1..=13).filter(|i| *i != 2) {
                let part = format!("ppt/slideLayouts/slideLayout{i}.xml");
                package.delete(&part).expect("a layout");
            }
            let main = "ppt/presentation.xml";
            let styles = "ppt/tableStyles.xml";
            let kind = format!("{KINDS}.tableStyles+xml");
            part_with(&mut package, styles, &kind, TABLE_STYLES).expect("styles");
            package.relate(main, "tableStyles", styles).expect("a link");
            let image = crate::render::RasterPage {
                width: 2,
                height: 1,
                rgba: vec![255, 0, 0, 255, 0, 0, 255, 255],
            };
            let picture = crate::render::encode_png(&image).expect("a picture");
            package.put_bytes("ppt/media/image1.png", picture);
            package
                .set_default_type("png", "image/png")
                .expect("a type");

            let charts: Map<String, Value> = serde_json::from_str(CHARTS).expect("charts");
            let mut frames = String::new();
            for (i, name) in charts.keys().enumerate() {
                frames.push_str(&format!(
                    r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="{}" name="{name}"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="0" y="0"/><a:ext cx="5080000" cy="3810000"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" r:id="rId{}"/></a:graphicData></a:graphic></p:graphicFrame>"#,
                    i + 2,
                    i + 2
                ));
            }
            let chart_slide = format!(
                r#"<p:sld {}><p:cSld><p:spTree>{}{frames}</p:spTree></p:cSld></p:sld>"#,
                super::edit::XMLNS,
                super::edit::TREE_HEAD
            );
            let mut list = String::new();
            let slides = SLIDES.into_iter().chain([("charts", chart_slide.as_str())]);
            for (i, (name, source)) in slides.enumerate() {
                let part = format!("ppt/slides/{name}.xml");
                part_with(&mut package, &part, &format!("{KINDS}.slide+xml"), source).expect(name);
                package
                    .relate(&part, "slideLayout", layout)
                    .expect("a link");
                let id = package.relate(main, "slide", &part).expect("a link");
                list.push_str(&format!(r#"<p:sldId id="{}" r:id="{id}"/>"#, 256 + i));
            }
            for (i, source) in charts.values().enumerate() {
                let part = format!("ppt/charts/chart{}.xml", i + 1);
                let source = source.as_str().expect("XML");
                part_with(&mut package, &part, CHART, source).expect("a chart");
                let id = package
                    .relate("ppt/slides/charts.xml", "chart", &part)
                    .expect("a link");
                assert_eq!(id, format!("rId{}", i + 2));
            }
            // The slides with pictures name them `rId9`.
            for name in ["text", "shapes"] {
                let part = format!("ppt/slides/{name}.xml");
                for i in 2..=7 {
                    let to = format!("https://example.com/{i}");
                    package
                        .relate_external(&part, "hyperlink", &to)
                        .expect("a link");
                }
                let link = package.relate_external(&part, "hyperlink", "https://example.com/a");
                assert_eq!(link.expect("a link"), "rId8");
                let id = package.relate(&part, "image", "ppt/media/image1.png");
                assert_eq!(id.expect("a link"), "rId9");
            }
            let source = String::from_utf8(package.bytes(main).expect("XML").to_vec());
            let source = source
                .expect("text")
                .replace("<p:sldIdLst/>", &format!("<p:sldIdLst>{list}</p:sldIdLst>"));
            package.put_bytes(main, source.into_bytes());
            let bytes = package.save().expect("bytes");
            Deck::open(&bytes).expect("a deck")
        }

        /// The sample, as the parts that the Blood tests build it from.
        #[test]
        fn sample_parts() {
            let deck = sample();
            let mut parts = Map::new();
            for name in deck.package.part_names() {
                if name.ends_with(".png") {
                    continue;
                }
                let bytes = deck.package.bytes(&name).expect("a part").to_vec();
                parts.insert(name, String::from_utf8(bytes).expect("text").into());
            }
            for name in deck.package.part_names() {
                let list = crate::zip_guard::relationship_part_path(&name);
                if let Ok(bytes) = deck.package.bytes(&list) {
                    let text = String::from_utf8(bytes.to_vec()).expect("text");
                    parts.insert(list, text.into());
                }
            }
            for name in ["_rels/.rels", "[Content_Types].xml"] {
                let bytes = deck.package.bytes(name).expect("a part").to_vec();
                parts.insert(name.into(), String::from_utf8(bytes).expect("text").into());
            }
            expect(AREA, "sample.json", format!("{}\n", Value::from(parts)));
        }

        fn context<'a>(deck: &'a Deck, chain: &Chain, shared: &'a Shared) -> Ctx<'a> {
            Ctx {
                package: &deck.package,
                book: FontBook::shared(),
                shared,
                part: chain.part.clone(),
                scheme: chain.scheme.clone(),
            }
        }

        fn spacing(s: Spacing) -> Value {
            match s {
                Spacing::Percent(v) => json!(["percent", round(v)]),
                Spacing::Points(v) => json!(["points", round(v)]),
            }
        }

        fn run(r: &RunProps) -> Value {
            json!({
                "size": round(r.size), "bold": r.bold, "italic": r.italic, "underline": r.underline,
                "strike": r.strike, "color": maybe(r.color),
                "fonts": [r.latin, r.east_asian, r.complex], "caps": format!("{:?}", r.caps),
                "baseline": round(r.baseline), "spacing": round(r.spacing),
                "highlight": maybe(r.highlight),
            })
        }

        fn paragraph(p: &ParaProps) -> Value {
            let bullet = match &p.bullet {
                Bullet::None => json!("none"),
                Bullet::Char(c) => json!(["char", c]),
                Bullet::Auto { kind, start } => json!(["auto", kind, start]),
                Bullet::Picture => json!("picture"),
            };
            let tabs: Vec<Value> = p
                .tabs
                .iter()
                .map(|t| json!([round(t.position), format!("{:?}", t.align)]))
                .collect();
            json!({
                "align": format!("{:?}", p.align), "rtl": p.rtl,
                "margins": [round(p.left), round(p.right), round(p.indent)],
                "line": spacing(p.line), "before": spacing(p.before), "after": spacing(p.after),
                "bullet": bullet, "bullet_color": maybe(p.bullet_color),
                "bullet_size": spacing(p.bullet_size), "bullet_font": p.bullet_font,
                "tabs": tabs, "default_tab": round(p.default_tab), "run": run(&p.run),
            })
        }

        fn levels(l: &Levels) -> Vec<Value> {
            l.0.iter().map(paragraph).collect()
        }

        fn body(b: &BodyProps) -> Value {
            json!({
                "insets": [round(b.left), round(b.top), round(b.right), round(b.bottom)],
                "anchor": format!("{:?}", b.anchor), "anchor_center": b.anchor_center,
                "wrap": b.wrap, "vertical": b.vertical, "rotation": round(b.rotation),
                "upright": b.upright, "columns": b.columns, "column_gap": round(b.column_gap),
                "font_scale": round(b.font_scale), "line_reduction": round(b.line_reduction),
                "fit": format!("{:?}", b.fit),
            })
        }

        fn look(l: &Look) -> Value {
            json!([
                round(l.size),
                l.bold,
                l.italic,
                l.underline,
                l.strike,
                color(l.color),
                l.font
            ])
        }

        fn words(w: &Words) -> Value {
            let runs: Vec<Value> = w
                .runs
                .iter()
                .map(|(r, l)| json!([r.start, r.end, look(l)]))
                .collect();
            let paragraphs: Vec<Value> = w
                .paragraphs
                .iter()
                .map(|p| {
                    json!([
                        p.range.start,
                        p.range.end,
                        format!("{:?}", p.align),
                        p.level,
                        p.has_bullet,
                        p.is_numbered,
                        look(&p.look)
                    ])
                })
                .collect();
            json!({
                "text": w.text, "runs": runs, "paragraphs": paragraphs, "area": rect(w.area),
                "anchor": format!("{:?}", w.anchor), "scale": round(w.scale), "line": round(w.line),
            })
        }

        /// The shapes right on a slide with their ids, as drawing numbers them.
        fn shapes_with_ids(tree: &Element) -> Vec<(String, &Element)> {
            let mut seen = std::collections::HashMap::new();
            tree.named("sp")
                .map(|e| {
                    let own = super::deck::non_visual(e).and_then(|n| n.child("cNvPr"));
                    let own = own.and_then(|p| p.attr("id")).unwrap_or("0");
                    (super::draw::shape_id(own, &mut seen), e)
                })
                .collect()
        }

        #[test]
        fn text_settings_of_all_levels() {
            let deck = sample();
            let part = "ppt/slides/text.xml";
            let chain = deck.chain(part).expect("a slide");
            let shared = Shared::default();
            let ctx = context(&deck, &chain, &shared);
            let mut all = Vec::new();
            for (id, shape) in shapes_with_ids(shape_tree(&chain.slide).expect("shapes")) {
                let placeholder = Placeholder::of(shape);
                let parents = placeholder.map(|p| chain.parents(&p)).unwrap_or_default();
                let layers: Vec<&Element> = std::iter::once(shape).chain(parents).collect();
                let style = layers.iter().find_map(|l| l.child("style"));
                let (own, props) = text_settings(&ctx, &chain, &layers, style, None);
                let options = DrawOptions {
                    prompts: false,
                    words: Some(WordsOf {
                        shape: id.clone(),
                        cell: None,
                        hide: false,
                    }),
                };
                let drawn = draw_slide(&deck, &chain, &Shared::default(), 1, options);
                all.push(json!({
                    "id": id, "layers": layers.len(), "levels": levels(&own), "body": body(&props),
                    "words": drawn.words.as_ref().map(words),
                }));
            }
            let made = json!({
                "title": slide_title(&chain.slide), "text": slide_text(&chain.slide),
                "layout": chain.layout_name(), "shapes": all,
            });
            expect(AREA, "text.json", format!("{made}\n"));
        }

        fn focus(f: &Focus) -> Value {
            match f {
                Focus::Linear { angle, scaled } => json!(["linear", round(*angle), scaled]),
                Focus::Circle(r) => json!(["circle", rect(*r)]),
                Focus::Rect(r) => json!(["box", rect(*r)]),
            }
        }

        fn paint(p: &Paint) -> Value {
            match p {
                Paint::None => json!("none"),
                Paint::Solid(c) => color(*c),
                Paint::Gradient { stops, focus: own } => {
                    let stops: Vec<Value> = stops
                        .iter()
                        .map(|s| json!([round(s.offset), color(s.color)]))
                        .collect();
                    json!({ "stops": stops, "focus": focus(own) })
                }
                Paint::Pattern { name, front, back } => {
                    json!({ "pattern": name, "front": color(*front), "back": color(*back) })
                }
                Paint::Picture {
                    source,
                    target,
                    tile,
                    opacity,
                    ..
                } => json!({
                    "source": rect(*source), "target": rect(*target),
                    "tile": tile.as_ref().map(|t| format!("{t:?}")), "opacity": round(*opacity),
                }),
            }
        }

        fn line(l: &Line) -> Value {
            // The rest is private there.
            let text = format!("{l:?}");
            let rest = text.rfind("dash: [").map(|at| &text[at..]);
            json!({ "paint": paint(&l.paint), "width": round(l.width), "rest": rest })
        }

        #[test]
        fn shapes() {
            let deck = sample();
            let chain = deck.chain("ppt/slides/shapes.xml").expect("a slide");
            let shared = Shared::default();
            let ctx = context(&deck, &chain, &shared);
            let drawn = draw_slide(&deck, &chain, &shared, 1, DrawOptions::default());
            let boxes: Vec<Value> = drawn
                .shapes
                .iter()
                .map(|s| {
                    json!([
                        s.id,
                        s.kind,
                        rect(s.rect),
                        round(s.rotation),
                        s.flip.0,
                        s.flip.1,
                        s.parent,
                        maybe(s.fill),
                        s.has_line
                    ])
                })
                .collect();
            let mut own = Map::new();
            for (id, shape) in shapes_with_ids(shape_tree(&chain.slide).expect("shapes")) {
                let Some(properties) = shape.child("spPr") else {
                    continue;
                };
                let mut stroke = Line::default();
                if let Some(ln) = properties.child("ln") {
                    stroke.apply(&ctx, ln, None);
                }
                let fill = Paint::child(&ctx, properties, None);
                own.insert(
                    id,
                    json!({ "fill": fill.as_ref().map(paint), "line": line(&stroke) }),
                );
            }
            let mut shadows = Vec::new();
            shadows_in(&drawn.page.ops, &mut shadows);
            let made = json!({
                "background": color(drawn.background), "boxes": boxes, "own": own,
                "shadows": shadows,
            });
            expect(AREA, "shapes.json", format!("{made}\n"));
        }

        fn shadows_in(ops: &[Op], out: &mut Vec<Value>) {
            for op in ops {
                match op {
                    Op::Group { ops, .. } => shadows_in(ops, out),
                    Op::Shadow {
                        color: own,
                        offset,
                        blur,
                        ..
                    } => out.push(json!([
                        color(*own),
                        round(offset.0),
                        round(offset.1),
                        round(*blur)
                    ])),
                    _ => {}
                }
            }
        }

        fn solid(fill: &Fill) -> Value {
            match fill {
                Fill::Solid(c) => color(*c),
                _ => json!("other"),
            }
        }

        /// The paths and texts of a drawing, in their order.
        fn flat(ops: &[Op], paths: &mut Vec<Value>, texts: &mut Vec<String>) {
            for op in ops {
                match op {
                    Op::Group { ops, .. } => flat(ops, paths, texts),
                    Op::Glyphs(run) => texts.push(run.text.clone()),
                    Op::Path {
                        path, fill, stroke, ..
                    } => {
                        let b = path.bounds();
                        let area = Rect::new(b.left(), b.top(), b.width(), b.height());
                        let stroke = stroke.as_ref();
                        paths.push(json!([
                            fill.as_ref().map(solid),
                            stroke.map(|s| json!([color(s.color), round(s.width)])),
                            rect(area)
                        ]));
                    }
                    _ => {}
                }
            }
        }

        #[test]
        fn tables() {
            let deck = sample();
            let chain = deck.chain("ppt/slides/tables.xml").expect("a slide");
            let shared = Shared::default();
            let ctx = context(&deck, &chain, &shared);
            let base = super::draw::base_levels(&ctx, &chain, None);
            let tree = shape_tree(&chain.slide).expect("shapes");
            let mut all = Vec::new();
            for frame in tree.named("graphicFrame") {
                let tbl = frame
                    .path(&["graphic", "graphicData", "tbl"])
                    .expect("a table");
                let draw = |wanted: Option<&WordsOf>, ops: &mut Vec<Op>| {
                    super::table::draw(&ctx, tbl, &base, 300.0, &Default::default(), wanted, ops)
                };
                let mut ops = Vec::new();
                let table = draw(None, &mut ops);
                let (mut paths, mut texts) = (Vec::new(), Vec::new());
                flat(&ops, &mut paths, &mut texts);
                let mut cells = Vec::new();
                for row in 0..table.rows.len() {
                    for column in 0..table.columns.len() {
                        let wanted = WordsOf {
                            shape: String::new(),
                            cell: Some((row, column)),
                            hide: false,
                        };
                        if let Some(own) = draw(Some(&wanted), &mut Vec::new()).words {
                            cells.push(json!([
                                row,
                                column,
                                look(&own.paragraphs[0].look),
                                rect(own.area),
                                format!("{:?}", own.anchor)
                            ]));
                        }
                    }
                }
                all.push(json!({
                    "columns": table.columns.iter().map(|v| round(*v)).collect::<Vec<_>>(),
                    "rows": table.rows.iter().map(|v| round(*v)).collect::<Vec<_>>(),
                    "merged": table.merged, "cells": cells, "paths": paths,
                }));
            }
            expect(AREA, "tables.json", format!("{}\n", Value::from(all)));
        }

        /// A list as its length and its first entries: one chart claims thousands of points.
        fn start<T: serde::Serialize>(list: &[T]) -> Value {
            json!([list.len(), list.iter().take(9).collect::<Vec<_>>()])
        }

        #[test]
        fn charts() {
            // The words of a chart take the room that the fonts of this computer give them.
            if FontBook::shared().face("Arial", false, false).family != "Arial" {
                return;
            }
            let deck = sample();
            let chain = deck.chain("ppt/slides/charts.xml").expect("a slide");
            let sources: Map<String, Value> = serde_json::from_str(CHARTS).expect("charts");
            let mut all = Map::new();
            for (i, name) in sources.keys().enumerate() {
                let part = format!("ppt/charts/chart{}.xml", i + 1);
                let shared = Shared::default();
                let ctx = context(&deck, &chain, &shared);
                let doc = deck.package.xml(&part).expect("a chart");
                let chart = Chart::read(&doc.root).expect("a chart");
                let groups: Vec<Value> = chart
                    .groups
                    .iter()
                    .map(|g| {
                        let series: Vec<Value> = g
                            .series
                            .iter()
                            .map(|s| json!([s.index, s.name, start(&s.values)]))
                            .collect();
                        json!([g.kind.name(), g.grouping, series])
                    })
                    .collect();
                let mut ops = Vec::new();
                chart::draw(&ctx, &part, 400.0, 300.0, &mut ops);
                let (mut paths, mut texts) = (Vec::new(), Vec::new());
                flat(&ops, &mut paths, &mut texts);
                all.insert(
                    name.clone(),
                    json!({
                        "title": chart.title(), "categories": start(&chart.categories),
                        "groups": groups, "table": start(&data_table(&chart)), "paths": paths, "texts": texts,
                        "notes": shared.take_notes(),
                    }),
                );
            }
            expect(AREA, "charts.json", format!("{}\n", Value::from(all)));
        }

        #[test]
        fn colors() {
            let deck = sample();
            let chain = deck.chain("ppt/slides/text.xml").expect("a slide");
            let bases = [
                r#"a:srgbClr val="4472C4""#,
                r#"a:srgbClr val="808080""#,
                r#"a:schemeClr val="accent2""#,
                r#"a:hslClr hue="14400000" sat="60000" lum="35%""#,
                r#"a:scrgbClr r="20000" g="50%" b="90000""#,
            ];
            let changes = [
                "tint", "shade", "alpha", "alphaMod", "alphaOff", "lum", "lumMod", "lumOff", "sat",
                "satMod", "satOff", "hue", "hueMod", "hueOff", "red", "redMod", "redOff", "green",
                "greenMod", "greenOff", "blue", "blueMod", "blueOff", "comp", "inv", "gray",
                "gamma", "invGamma",
            ];
            let mut sources = Vec::new();
            for base in bases {
                let tag = base.split(' ').next().expect("a name");
                for change in changes {
                    for value in ["20000", "65000", "140000", "-30000", "7200000"] {
                        // Those without a value are the same each time.
                        if matches!(change, "comp" | "inv" | "gray" | "gamma" | "invGamma")
                            && value != "20000"
                        {
                            continue;
                        }
                        sources.push(format!(r#"<{base}><a:{change} val="{value}"/></{tag}>"#));
                    }
                }
                sources.push(format!(
                    r#"<{base}><a:lumMod val="40%"/><a:lumOff val="60000"/><a:satMod val="130000"/><a:alpha val="70000"/><a:shade val="80000"/></{tag}>"#
                ));
                sources.push(format!(
                    r#"<{base}><a:lumMod val="x"/><a:nope val="5"/><a:tint/></{tag}>"#
                ));
            }
            for name in [
                "bg1", "tx1", "bg2", "tx2", "dk1", "lt1", "dk2", "lt2", "accent1", "accent6",
                "accent7", "hlink", "folHlink", "phClr", "",
            ] {
                sources.push(format!(r#"<a:schemeClr val="{name}"/>"#));
            }
            for name in ["window", "windowText", "btnFace", "menu", "nope"] {
                sources.push(format!(r#"<a:sysClr val="{name}"/>"#));
                sources.push(format!(r#"<a:sysClr val="{name}" lastClr="AB12cd"/>"#));
            }
            for name in [
                "red",
                "dkBlue",
                "darkBlue",
                "ltGray",
                "lightGrey",
                "medSlateBlue",
                "cornsilk",
                "nope",
                "",
            ] {
                sources.push(format!(r#"<a:prstClr val="{name}"/>"#));
            }
            for source in [
                r#"<a:srgbClr val="12"/>"#,
                r#"<a:srgbClr val="GGGGGG"/>"#,
                r#"<a:srgbClr/>"#,
                r#"<a:scrgbClr r="1" g="2"/>"#,
                r#"<a:hslClr hue="-99999999" sat="500000" lum="-5"/>"#,
                r#"<a:noFill/>"#,
            ] {
                sources.push(source.to_owned());
            }
            let all: Vec<Value> = sources
                .iter()
                .map(|source| {
                    let e = snippet(source).expect("XML");
                    json!([
                        source,
                        maybe(chain.scheme.color(&e, Some(Color::rgb(1, 2, 3))))
                    ])
                })
                .collect();
            let lines: Vec<String> = all.iter().map(Value::to_string).collect();
            expect(
                AREA,
                "colors.json",
                format!("[\n{}\n]\n", lines.join(",\n")),
            );
        }
    }
}
