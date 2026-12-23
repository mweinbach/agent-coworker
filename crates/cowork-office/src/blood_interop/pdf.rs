//! Fixtures for `blood/drawing_pdf`: pages, and what our PDFs of them hold.
//!
//! Text is in the bundled Noto Sans, and the fixtures say which glyphs it's made of. Fonts stay out of them. The Blood
//! test reads the font from the Cargo registry.

use std::collections::BTreeMap;
use std::path::Path as FilePath;
use std::sync::Arc;

use data_encoding::BASE64;
use serde_json::{Value, json};

use super::expect_json;
use crate::render::fonts::{Face, FontBook};
use crate::render::image::{ImageData, Recolor};
use crate::render::text::{
    Align, GlyphRun, ParagraphOptions, TabAlign, TabStop, TextRun, TextStyle, layout_paragraph,
};
use crate::render::{
    Color, Fill, GradientStop, LineCap, LineJoin, Op, Page, Path, PathBuilder, PdfMetadata, Rect,
    Stroke, Transform, pattern, write_pdf,
};

const FACES: [&str; 4] = ["Regular", "Bold", "Italic", "BoldItalic"];

/// Writes pages as JSON. Pictures and faces go into lists and are named by their place there.
#[derive(Default)]
struct Dump {
    pictures: Vec<(Arc<ImageData>, Value)>,
    faces: Vec<(Arc<Face>, Value)>,
    /// Where to write the files of the fonts. Without it, they have to be bundled.
    folder: Option<std::path::PathBuf>,
}

impl Dump {
    fn pages(mut self, pages: &[Page]) -> Value {
        let pages: Vec<_> = pages
            .iter()
            .map(|p| {
                json!({
                    "width": p.width, "height": p.height, "background": color(p.background), "name": p.name,
                    "text": p.text(), "ops": self.ops(&p.ops),
                })
            })
            .collect();
        let pictures: Vec<_> = self.pictures.into_iter().map(|p| p.1).collect();
        let faces: Vec<_> = self.faces.into_iter().map(|f| f.1).collect();
        json!({ "pages": pages, "pictures": pictures, "faces": faces })
    }

    fn ops(&mut self, ops: &[Op]) -> Vec<Value> {
        ops.iter().map(|op| self.op(op)).collect()
    }

    fn op(&mut self, op: &Op) -> Value {
        match op {
            Op::Path {
                path,
                fill,
                even_odd,
                stroke,
            } => {
                let fill = fill.as_ref().map(|f| self.fill(f));
                let stroke = stroke.as_ref().map(|s| {
                    json!({
                        "color": color(s.color), "width": s.width, "dash": s.dash,
                        "cap": match s.cap { LineCap::Butt => 0, LineCap::Round => 1, LineCap::Square => 2 },
                        "join": match s.join { LineJoin::Round => 1, LineJoin::Bevel => 2, _ => 0 },
                    })
                });
                json!({ "path": outline(path), "fill": fill, "evenOdd": even_odd, "stroke": stroke })
            }
            Op::Glyphs(run) => {
                let glyphs: Vec<_> = run
                    .glyphs
                    .iter()
                    .map(|g| json!([g.id, g.x, g.y, g.advance, g.text]))
                    .collect();
                json!({
                    "face": self.face(&run.face), "size": run.size, "color": color(run.color), "x": run.x,
                    "y": run.y, "width": run.width, "glyphs": glyphs, "text": run.text,
                })
            }
            Op::Image {
                image,
                rect: place,
                crop,
                opacity,
            } => json!({
                "picture": self.picture(image), "rect": rect(*place), "crop": crop.map(rect), "opacity": opacity,
            }),
            Op::Group {
                transform: t,
                clip,
                opacity,
                ops,
            } => json!({
                "transform": [t.sx, t.ky, t.kx, t.sy, t.tx, t.ty], "clip": clip.as_ref().map(outline),
                "opacity": opacity, "group": self.ops(ops),
            }),
            Op::Shadow {
                ops,
                color: c,
                offset,
                blur,
            } => {
                json!({ "shadow": self.ops(ops), "color": color(*c), "offset": offset, "blur": blur })
            }
            Op::Link { rect: area, url } => json!({ "link": url, "rect": rect(*area) }),
        }
    }

    fn fill(&mut self, fill: &Fill) -> Value {
        let list = |stops: &[GradientStop]| -> Vec<_> {
            stops
                .iter()
                .map(|s| json!([s.offset, color(s.color)]))
                .collect()
        };
        match fill {
            Fill::Solid(c) => json!({ "solid": color(*c) }),
            Fill::Linear { from, to, stops } => {
                json!({ "linear": [from.0, from.1, to.0, to.1], "stops": list(stops) })
            }
            Fill::Radial {
                center,
                radius,
                stops,
            } => json!({ "radial": [center.0, center.1, radius], "stops": list(stops) }),
            Fill::Tile {
                image,
                tile,
                smooth,
            } => json!({ "tile": rect(*tile), "picture": self.picture(image), "smooth": smooth }),
        }
    }

    fn picture(&mut self, image: &Arc<ImageData>) -> usize {
        if let Some(at) = self.pictures.iter().position(|p| Arc::ptr_eq(&p.0, image)) {
            return at;
        }
        let value = json!({
            "width": image.width, "height": image.height, "rgba": BASE64.encode(&image.rgba),
        });
        self.pictures.push((image.clone(), value));
        self.pictures.len() - 1
    }

    fn face(&mut self, face: &Arc<Face>) -> usize {
        if let Some(at) = self.faces.iter().position(|f| Arc::ptr_eq(&f.0, face)) {
            return at;
        }
        let (bytes, index) = font_file(face);
        let bytes = bytes.as_slice();
        let bundled = [
            ttf_noto_sans::REGULAR,
            ttf_noto_sans::BOLD,
            ttf_noto_sans::ITALIC,
            ttf_noto_sans::BOLD_ITALIC,
        ]
        .iter()
        .position(|b| *b == bytes)
        .map(|at| format!("NotoSans-{}.ttf", FACES[at]));
        let name = match (&self.folder, bundled) {
            (_, Some(name)) => name,
            (Some(folder), None) => {
                let name =
                    format!("font-{:?}", face.id).replace(|c: char| !c.is_alphanumeric(), "-");
                std::fs::write(folder.join(&name), bytes).expect("write the font");
                name
            }
            (None, None) => panic!("Only the bundled font can be in a fixture."),
        };
        let value = json!({
            "file": name, "index": index, "xScale": face.x_scale, "fakeBold": face.fake_bold,
            "fakeItalic": face.fake_italic,
        });
        self.faces.push((face.clone(), value));
        self.faces.len() - 1
    }
}

/// The file of a face, and its number in it. A face keeps both to itself, so the number is found by the names.
fn font_file(face: &Face) -> (Vec<u8>, u32) {
    let skrifa::font::Source::Blob(blob) = face.font.source() else {
        panic!("a font from a file");
    };
    let names = |font: &skrifa::Font| {
        let id = skrifa::raw::types::NameId::POSTSCRIPT_NAME;
        let name = font.names().get(id)?;
        Some(name.english_or_first()?.name().to_string())
    };
    let index = (0..64).find(|&i| {
        skrifa::Font::new(blob.clone(), i).is_some_and(|other| names(&other) == names(&face.font))
    });
    (blob.as_ref().to_vec(), index.expect("the face in its file"))
}

fn color(c: Color) -> [u8; 4] {
    [c.r, c.g, c.b, c.a]
}

fn rect(r: Rect) -> [f32; 4] {
    [r.x, r.y, r.w, r.h]
}

fn outline(path: &Path) -> Vec<Value> {
    use tiny_skia::PathSegment as S;
    path.segments()
        .map(|s| match s {
            S::MoveTo(p) => json!(["m", p.x, p.y]),
            S::LineTo(p) => json!(["l", p.x, p.y]),
            S::QuadTo(a, p) => json!(["q", a.x, a.y, p.x, p.y]),
            S::CubicTo(a, b, p) => json!(["c", a.x, a.y, b.x, b.y, p.x, p.y]),
            S::Close => json!(["z"]),
        })
        .collect()
}

/// What a PDF of ours holds. Everything but streams is readable in the file.
fn facts(pdf: &[u8]) -> Value {
    let text = String::from_utf8_lossy(pdf);
    let after = |key: &str, open: char, close: char| -> Vec<String> {
        text.split(key)
            .skip(1)
            .filter_map(|rest| rest.trim_start().strip_prefix(open)?.split(close).next())
            .map(str::to_owned)
            .collect()
    };
    let count = |what: &str| text.matches(what).count();
    let mut fonts: Vec<String> = text
        .split("/FontName/")
        .skip(1)
        .filter_map(|rest| rest.split('/').next()?.split_once('+'))
        .map(|(_, name)| name.to_owned())
        .collect();
    fonts.sort();
    json!({
        "boxes": after("/MediaBox", '[', ']'), "urls": addresses(&text),
        "destinations": count("/XYZ"), "pictures": count("/Subtype/Image/"), "jpegs": count("/DCTDecode"),
        "patterns": count("/PatternType 1"), "fonts": fonts, "bytes": pdf.len(),
    })
}

/// The web addresses of links. In a string, a parenthesis either has a partner or a backslash before it.
fn addresses(text: &str) -> Vec<String> {
    let address = |rest: &str| {
        let (mut out, mut depth) = (String::new(), 0);
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    out.extend(chars.next());
                    continue;
                }
                '(' => depth += 1,
                ')' if depth == 0 => break,
                ')' => depth -= 1,
                _ => {}
            }
            out.push(c);
        }
        out
    };
    text.split("/URI(").skip(1).map(address).collect()
}

fn circle(x: f32, y: f32, radius: f32) -> Path {
    let mut path = PathBuilder::new();
    path.push_circle(x, y, radius);
    path.finish().expect("a circle")
}

fn stops(list: &[(f32, Color)]) -> Vec<GradientStop> {
    list.iter()
        .map(|&(offset, color)| GradientStop { offset, color })
        .collect()
}

fn shape(path: Path, fill: Option<Fill>, stroke: Option<Stroke>) -> Op {
    Op::Path {
        path,
        fill,
        even_odd: false,
        stroke,
    }
}

fn picture(image: &Arc<ImageData>, rect: Rect, crop: Option<Rect>, opacity: f32) -> Op {
    Op::Image {
        image: image.clone(),
        rect,
        crop,
        opacity,
    }
}

fn pixels(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Arc<ImageData> {
    let rgba = (0..width * height)
        .flat_map(|i| pixel(i % width, i / width))
        .collect();
    Arc::new(ImageData {
        width,
        height,
        rgba,
    })
}

/// One of everything that isn't text.
fn drawing() -> Page {
    let mut page = Page::new(400.0, 330.0);
    page.background = Color::rgb(250, 248, 240);
    let (blue, orange) = (Color::rgb(30, 90, 200), Color::rgb(240, 120, 40));
    let area = |x, y, w, h| Rect::new(x, y, w, h).to_path().expect("an area");
    let card = Op::fill_rect(Rect::new(20.0, 20.0, 100.0, 60.0), Color::WHITE).expect("a card");
    page.ops.push(Op::Shadow {
        ops: vec![card.clone()],
        color: Color::BLACK.with_alpha(0.5),
        offset: (4.0, 4.0),
        blur: 8.0,
    });
    page.ops.push(card);
    for (i, name) in ["pct25", "wdUpDiag", "smGrid", "horzBrick"]
        .iter()
        .enumerate()
    {
        page.ops.push(shape(
            area(140.0 + 60.0 * i as f32, 20.0, 50.0, 60.0),
            pattern::fill(name, blue, Color::rgb(255, 230, 160)),
            Some(Stroke::solid(blue, 1.0)),
        ));
    }
    let faded = Fill::Linear {
        from: (20.0, 100.0),
        to: (120.0, 180.0),
        stops: stops(&[(0.0, blue), (1.0, orange.with_alpha(0.1))]),
    };
    page.ops
        .push(shape(area(20.0, 100.0, 100.0, 80.0), Some(faded), None));
    let round = circle(180.0, 140.0, 38.0);
    let radial = Fill::Radial {
        center: (180.0, 140.0),
        radius: 38.0,
        stops: stops(&[(0.1, blue), (0.5, Color::WHITE), (0.5, orange), (0.9, blue)]),
    };
    let dashed = Stroke {
        dash: vec![6.0, 3.0],
        ..Stroke::solid(Color::BLACK, 2.0)
    };
    page.ops
        .push(shape(round.clone(), Some(radial), Some(dashed)));
    let photo = pixels(64, 64, |x, y| {
        [x as u8 * 4, y as u8 * 4, (x * y / 16) as u8, 255]
    });
    let gray = Arc::new(photo.recolored(&Recolor::Grayscale));
    let glass = pixels(16, 16, |x, y| [200, 30, 60, (x * 8 + y * 8) as u8]);
    page.ops.push(Op::Group {
        transform: Transform::from_translate(100.0, 0.0),
        clip: Some(round),
        opacity: 0.6,
        ops: vec![picture(
            &photo,
            Rect::new(130.0, 100.0, 100.0, 80.0),
            None,
            1.0,
        )],
    });
    let part = Rect::new(0.5, 0.25, 0.5, 0.5);
    page.ops.push(picture(
        &photo,
        Rect::new(330.0, 100.0, 60.0, 40.0),
        Some(part),
        1.0,
    ));
    page.ops.push(picture(
        &gray,
        Rect::new(330.0, 145.0, 60.0, 40.0),
        None,
        0.5,
    ));
    page.ops.push(picture(
        &glass,
        Rect::new(20.0, 200.0, 40.0, 40.0),
        None,
        1.0,
    ));
    let tiles = pixels(8, 8, |x, y| [x as u8 * 30, y as u8 * 30, 120, 255]);
    let tiled = Fill::Tile {
        image: tiles,
        tile: Rect::new(80.0, 200.0, 12.0, 12.0),
        smooth: true,
    };
    page.ops
        .push(shape(area(75.0, 195.0, 60.0, 50.0), Some(tiled), None));
    let mut star = PathBuilder::new();
    for i in 0..5 {
        let (sin, cos) = (i as f32 * 144.0).to_radians().sin_cos();
        let (x, y) = (180.0 + 30.0 * sin, 225.0 - 30.0 * cos);
        if i == 0 {
            star.move_to(x, y);
        } else {
            star.line_to(x, y);
        }
    }
    star.close();
    page.ops.push(Op::Path {
        path: star.finish().expect("a star"),
        fill: Some(Fill::Solid(orange.with_alpha(0.5))),
        even_odd: true,
        stroke: Some(Stroke {
            join: LineJoin::Round,
            ..Stroke::solid(blue.with_alpha(0.5), 4.0)
        }),
    });
    for (i, (cap, join)) in [
        (LineCap::Butt, LineJoin::Miter),
        (LineCap::Round, LineJoin::Round),
        (LineCap::Square, LineJoin::Bevel),
    ]
    .into_iter()
    .enumerate()
    {
        let mut line = PathBuilder::new();
        let x = 230.0 + 55.0 * i as f32;
        line.move_to(x, 240.0);
        line.quad_to(x + 5.0, 205.0, x + 20.0, 210.0);
        line.line_to(x + 40.0, 240.0);
        let stroke = Stroke {
            cap,
            join,
            ..Stroke::solid(blue, 8.0)
        };
        page.ops
            .push(shape(line.finish().expect("a line"), None, Some(stroke)));
    }
    page
}

fn paragraph(
    page: &mut Page,
    y: f32,
    book: &FontBook,
    runs: &[TextRun],
    options: ParagraphOptions,
) {
    let options = ParagraphOptions {
        width: 360.0,
        ..options
    };
    layout_paragraph(book, runs, &options).draw(20.0, y, &mut page.ops);
}

fn style(family: &str, size: f32) -> TextStyle {
    TextStyle {
        family: family.into(),
        size,
        ..TextStyle::default()
    }
}

fn words(book: &FontBook) -> Page {
    let mut page = Page::new(400.0, 300.0);
    page.name = Some("words".into());
    let base = || style("Noto Sans", 13.0);
    let runs = [
        TextRun::new("office affluent AVA To. ", base()),
        TextRun::new(
            "bold",
            TextStyle {
                bold: true,
                ..base()
            },
        ),
        TextRun::new(" and ", base()),
        TextRun::new(
            "italic",
            TextStyle {
                italic: true,
                ..base()
            },
        ),
    ];
    paragraph(&mut page, 10.0, book, &runs, ParagraphOptions::default());
    let text =
        "Justified text spreads its words so that both edges line up, apart from the last line.";
    let justified = ParagraphOptions {
        align: Align::Justify,
        ..Default::default()
    };
    paragraph(
        &mut page,
        40.0,
        book,
        &[TextRun::new(text, base())],
        justified,
    );
    let mixed = "\u{3b1}\u{3b2}\u{3b3} \u{416}\u{438}\u{442}\u{44c} e\u{301}\u{323} na\u{ef}ve\u{a0}\u{20ac} (a\\b)";
    paragraph(
        &mut page,
        90.0,
        book,
        &[TextRun::new(mixed, base())],
        ParagraphOptions::default(),
    );
    let tabs = ParagraphOptions {
        tabs: vec![TabStop {
            position: 360.0,
            align: TabAlign::Right,
            leader: Some('.'),
        }],
        ..Default::default()
    };
    paragraph(
        &mut page,
        120.0,
        book,
        &[TextRun::new("Chapter one\t12", base())],
        tabs,
    );
    let spaced = TextStyle {
        letter_spacing: 3.0,
        color: Color::rgb(200, 20, 20).with_alpha(0.5),
        ..base()
    };
    paragraph(
        &mut page,
        150.0,
        book,
        &[TextRun::new("Letters apart", spaced)],
        ParagraphOptions::default(),
    );
    // Faces that stand in for others.
    let mut fakes = Page::new(1.0, 1.0);
    let line = [TextRun::new("Narrow, bold and italic", base())];
    paragraph(&mut fakes, 180.0, book, &line, ParagraphOptions::default());
    let fakes = fakes.ops.into_iter().filter_map(|op| match op {
        Op::Glyphs(run) => Some(run),
        _ => None,
    });
    for run in fakes {
        let mut face = Face::clone(&run.face);
        face.x_scale = 0.8;
        face.fake_bold = true;
        face.fake_italic = true;
        let face = Arc::new(face);
        let mut glyphs = run.glyphs.clone();
        for glyph in &mut glyphs {
            glyph.x *= 0.8;
            glyph.advance *= 0.8;
        }
        page.ops.push(Op::Glyphs(GlyphRun {
            face,
            glyphs,
            width: run.width * 0.8,
            ..run
        }));
    }
    let link = TextStyle {
        link: Some("https://example.com/a?b=c&d=(e)".into()),
        underline: true,
        ..base()
    };
    let mut ops = Vec::new();
    layout_paragraph(
        book,
        &[TextRun::new("A turned link", link)],
        &ParagraphOptions::default(),
    )
    .draw(0.0, 0.0, &mut ops);
    page.ops.push(Op::Group {
        transform: Transform::from_translate(30.0, 280.0).pre_concat(Transform::from_rotate(-20.0)),
        clip: None,
        opacity: 1.0,
        ops,
    });
    page
}

/// Links that are kept, and those that aren't.
fn links() -> Page {
    let mut page = Page::new(612.0, 792.5);
    page.name = Some("links".into());
    let urls = [
        "https://example.com/",
        "HTTP://example.com/x",
        "mailto:a@example.com",
        "#words",
        "#links",
        "#gone",
        "javascript:alert(1)",
        "file:///etc/passwd",
        "https://example.com/\n",
        "https://example.com/)>>endobj",
        "",
        "ftp://example.com/",
        "https:/example.com",
        " https://example.com/",
    ];
    for (i, url) in urls.iter().enumerate() {
        page.ops.push(Op::Link {
            rect: Rect::new(20.0, 20.0 + 20.0 * i as f32, 100.0, 15.0),
            url: (*url).into(),
        });
    }
    page
}

fn info(title: Option<&str>, author: Option<&str>) -> PdfMetadata {
    PdfMetadata {
        title: title.map(str::to_owned),
        author: author.map(str::to_owned),
    }
}

fn samples() -> Vec<(&'static str, Vec<Page>, PdfMetadata)> {
    let book = FontBook::bundled_only();
    let odd = Page::new(f32::NAN, 1e9);
    vec![
        (
            "drawing",
            vec![drawing(), drawing()],
            info(Some("Sample (1) \u{e9}\u{1f600}"), Some("A & <B>")),
        ),
        (
            "text",
            vec![words(&book), links(), odd],
            PdfMetadata::default(),
        ),
    ]
}

fn write(pages: &[Page], info: &PdfMetadata) -> Vec<u8> {
    write_pdf(&pages.iter().collect::<Vec<_>>(), info).expect("a PDF")
}

#[test]
fn pages() {
    for (name, pages, info) in samples() {
        let mut made = BTreeMap::new();
        made.insert("rust", facts(&write(&pages, &info)));
        made.insert(
            "info",
            json!({ "title": info.title, "author": info.author }),
        );
        made.insert("input", Dump::default().pages(&pages));
        // On one line, as most of it is coordinates.
        let text = serde_json::to_string(&made).expect("JSON");
        super::expect("pdf", &format!("{name}.json"), text + "\n");
    }
    expect_json("pdf", "faces.json", &FACES);
}

/// Writes the pages, our PDFs of them and some with the fonts of this computer to the folder `COWORK_PDF_SAMPLES`, to
/// compare them by eye.
#[test]
#[ignore = "writes files for manual review"]
fn sample_files() {
    let Some(folder) = std::env::var_os("COWORK_PDF_SAMPLES") else {
        return;
    };
    let folder = FilePath::new(&folder);
    let mut all = samples();
    all.push((
        "system",
        vec![system_text(), system_scripts()],
        info(Some("System fonts"), None),
    ));
    for (name, pages, info) in all {
        std::fs::write(
            folder.join(format!("{name}-rust.pdf")),
            write(&pages, &info),
        )
        .unwrap();
        let dump = Dump {
            folder: Some(folder.to_owned()),
            ..Dump::default()
        };
        let made = json!({
            "info": { "title": info.title, "author": info.author }, "input": dump.pages(&pages),
        });
        std::fs::write(folder.join(format!("{name}.json")), made.to_string()).unwrap();
    }
}

fn system_text() -> Page {
    let book = FontBook::shared();
    let mut page = Page::new(400.0, 400.0);
    for (i, family) in [
        "Calibri",
        "Aptos",
        "Cambria",
        "Times New Roman",
        "Courier New",
        "Hiragino Sans",
        "STIX Two Text",
        "Helvetica Neue",
        "Hoefler Text",
        "Google Sans",
    ]
    .iter()
    .enumerate()
    {
        let runs = [
            TextRun::new(format!("{family}: office affluent "), style(family, 12.0)),
            TextRun::new(
                "bold ",
                TextStyle {
                    bold: true,
                    ..style(family, 12.0)
                },
            ),
            TextRun::new(
                "italic",
                TextStyle {
                    italic: true,
                    ..style(family, 12.0)
                },
            ),
        ];
        let y = 10.0 + 34.0 * i as f32;
        paragraph(&mut page, y, book, &runs, ParagraphOptions::default());
    }
    page
}

fn system_scripts() -> Page {
    let book = FontBook::shared();
    let mut page = Page::new(400.0, 400.0);
    for (i, text) in [
        "\u{65e5}\u{672c}\u{8a9e}\u{306e}\u{6587}\u{7ae0} \u{4e2d}\u{6587} \u{20bb7}",
        "\u{d55c}\u{ad6d}\u{c5b4} \u{1112}\u{1161}\u{11ab}",
        "\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{5e2}\u{5d5}\u{5dc}\u{5dd} 123",
        "\u{627}\u{644}\u{639}\u{631}\u{628}\u{64a}\u{629} \u{644}\u{627} 456",
        "\u{939}\u{93f}\u{928}\u{94d}\u{926}\u{940} \u{915}\u{94d}\u{937}\u{947}\u{924}\u{94d}\u{930}",
        "\u{e20}\u{e32}\u{e29}\u{e32}\u{e44}\u{e17}\u{e22} \u{e19}\u{e49}\u{e33}",
        "\u{1f680}\u{2705} \u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} \u{1f1e9}\u{1f1ea} text",
        "\u{1d400}\u{1d401} \u{221e} \u{2211} \u{fb01}",
    ]
    .iter()
    .enumerate()
    {
        let y = 10.0 + 40.0 * i as f32;
        let run = [TextRun::new(*text, style("Arial", 18.0))];
        paragraph(&mut page, y, book, &run, ParagraphOptions::default());
    }
    page
}
