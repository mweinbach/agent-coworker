use super::fonts::FontBook;
use super::text::*;
use super::*;

fn style() -> TextStyle {
    TextStyle {
        family: "Noto Sans".into(),
        size: 20.0,
        ..TextStyle::default()
    }
}

fn lines(layout: &ParagraphLayout, text: &str) -> Vec<String> {
    layout
        .lines
        .iter()
        .map(|l| text[l.range.clone()].trim_end().to_owned())
        .collect()
}

#[test]
fn wraps_between_words_and_breaks_long_ones() {
    let book = FontBook::bundled_only();
    let text = "The quick brown fox jumps";
    let width = measure(&book, "The quick brown", &style()) + 1.0;
    let options = ParagraphOptions {
        width,
        ..Default::default()
    };
    let layout = layout_paragraph(&book, &[TextRun::new(text, style())], &options);
    assert_eq!(lines(&layout, text), ["The quick brown", "fox jumps"]);
    assert!(layout.lines.iter().all(|l| l.width <= width));

    let long = "Pneumonoultramicroscopic";
    let options = ParagraphOptions {
        width: 60.0,
        ..Default::default()
    };
    let layout = layout_paragraph(&book, &[TextRun::new(long, style())], &options);
    assert!(layout.lines.len() > 2);
    assert_eq!(lines(&layout, long).concat(), long);
}

#[test]
fn a_word_split_across_runs_stays_together() {
    let book = FontBook::bundled_only();
    let bold = TextStyle {
        bold: true,
        ..style()
    };
    let runs = [
        TextRun::new("one two", style()),
        TextRun::new("three", bold),
    ];
    let options = ParagraphOptions {
        width: measure(&book, "one twoth", &style()),
        ..Default::default()
    };
    let layout = layout_paragraph(&book, &runs, &options);
    assert_eq!(lines(&layout, "one twothree")[0], "one");
}

#[test]
fn alignment_moves_and_stretches_lines() {
    let book = FontBook::bundled_only();
    let run = [TextRun::new("aa bb cc dd", style())];
    let natural = measure(&book, "aa bb cc", &style());
    let place = |align| {
        let options = ParagraphOptions {
            width: natural + 12.0,
            align,
            ..Default::default()
        };
        let layout = layout_paragraph(&book, &run, &options);
        (layout.lines[0].x, layout.lines[0].width)
    };
    assert_eq!(place(Align::Left).0, 0.0);
    assert!((place(Align::Center).0 - 6.0).abs() < 0.1);
    assert!((place(Align::Right).0 - 12.0).abs() < 0.1);
    assert!((place(Align::Justify).1 - natural - 12.0).abs() < 0.1);
}

#[test]
fn tabs_reach_their_stops() {
    let book = FontBook::bundled_only();
    let options = ParagraphOptions {
        width: 300.0,
        tabs: vec![TabStop {
            position: 200.0,
            align: TabAlign::Right,
            leader: Some('.'),
        }],
        ..Default::default()
    };
    let layout = layout_paragraph(&book, &[TextRun::new("Intro\t12", style())], &options);
    assert!((layout.lines[0].width - 200.0).abs() < 0.1);
}

#[test]
fn hard_breaks_and_empty_paragraphs_keep_their_height() {
    let book = FontBook::bundled_only();
    let layout = layout_paragraph(
        &book,
        &[TextRun::new("a\n\nb", style())],
        &ParagraphOptions::default(),
    );
    assert_eq!(layout.lines.len(), 3);
    let one = layout.lines[0].height;
    assert!((layout.height - one * 3.0).abs() < 0.01);

    let options = ParagraphOptions {
        empty_style: style(),
        ..Default::default()
    };
    let empty = layout_paragraph(&book, &[], &options);
    assert!((empty.height - one).abs() < 0.01);
}

#[test]
fn right_to_left_text_is_reordered() {
    let book = FontBook::shared();
    let options = ParagraphOptions {
        width: 300.0,
        align: Align::Right,
        right_to_left: true,
        ..Default::default()
    };
    let text = "\u{5e9}\u{5dc}\u{5d5}\u{5dd} abc";
    let layout = layout_paragraph(book, &[TextRun::new(text, style())], &options);
    let mut ops = Vec::new();
    layout.draw(0.0, 0.0, &mut ops);
    let runs: Vec<_> = ops
        .iter()
        .filter_map(|op| match op {
            Op::Glyphs(run) => Some((run.x, run.text.trim().to_owned())),
            _ => None,
        })
        .filter(|(_, text)| !text.is_empty())
        .collect();
    let latin = runs.iter().find(|r| r.1 == "abc").unwrap();
    assert!(
        runs.iter().all(|r| r.1 == "abc" || r.0 > latin.0),
        "{runs:?}"
    );
}

#[test]
fn inline_objects_take_space_in_the_line() {
    let book = FontBook::bundled_only();
    let object = InlineObject {
        id: 7,
        width: 40.0,
        height: 80.0,
    };
    let runs = [
        TextRun::new("a", style()),
        TextRun::object(object, style()),
        TextRun::new("b", style()),
    ];
    let layout = layout_paragraph(&book, &runs, &ParagraphOptions::default());
    let line = &layout.lines[0];
    assert!(line.height >= 80.0);
    assert_eq!(line.objects[0].object.id, 7);
    assert!((line.objects[0].rect.y + 80.0 - line.baseline).abs() < 0.01);
}

fn page_with(ops: Vec<Op>) -> RasterPage {
    let mut page = Page::new(100.0, 100.0);
    page.ops = ops;
    rasterize(
        &page,
        RasterOptions {
            scale: 1.0,
            max_side: 1000,
        },
    )
    .unwrap()
}

#[test]
fn draws_shapes_text_pictures_and_clips() {
    let red = Color::rgb(255, 0, 0);
    let square = Op::fill_rect(Rect::new(0.0, 0.0, 100.0, 100.0), red).unwrap();
    let clipped = page_with(vec![Op::Group {
        transform: Transform::from_translate(10.0, 10.0),
        clip: Rect::new(0.0, 0.0, 20.0, 20.0).to_path(),
        opacity: 0.5,
        ops: vec![square],
    }]);
    assert_eq!(clipped.pixel(5, 5), [255, 255, 255, 255]);
    assert_eq!(clipped.pixel(40, 40), [255, 255, 255, 255]);
    let mixed = clipped.pixel(20, 20);
    assert!(
        mixed[0] == 255 && (120..=135).contains(&mixed[1]),
        "{mixed:?}"
    );

    let picture = ImageData {
        width: 2,
        height: 1,
        rgba: vec![0, 0, 255, 255, 0, 255, 0, 255],
    };
    let shown = page_with(vec![Op::Image {
        image: Arc::new(picture),
        rect: Rect::new(0.0, 0.0, 100.0, 100.0),
        crop: Some(Rect::new(0.5, 0.0, 0.5, 1.0)),
        opacity: 1.0,
    }]);
    assert_eq!(shown.pixel(80, 50), [0, 255, 0, 255]);

    let book = FontBook::bundled_only();
    let mut ops = Vec::new();
    layout_paragraph(
        &book,
        &[TextRun::new("HHHH", style())],
        &ParagraphOptions::default(),
    )
    .draw(5.0, 5.0, &mut ops);
    let text = page_with(ops);
    let dark = text
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[0] < 128)
        .count();
    assert!(dark > 100, "only {dark} dark pixels");
    let png = encode_png(&text).unwrap();
    assert_eq!(ImageData::decode(&png).unwrap().rgba, text.rgba);
}

fn red_square(x: f32, y: f32, side: f32) -> Op {
    Op::fill_rect(Rect::new(x, y, side, side), Color::rgb(255, 0, 0)).unwrap()
}

#[test]
fn nested_clips_combine() {
    let diamond = {
        let mut path = PathBuilder::new();
        path.move_to(50.0, 10.0);
        path.line_to(90.0, 50.0);
        path.line_to(50.0, 90.0);
        path.line_to(10.0, 50.0);
        path.close();
        path.finish()
    };
    let group = |clip, ops| Op::Group {
        transform: Transform::identity(),
        clip,
        opacity: 1.0,
        ops,
    };
    let left_half = Rect::new(0.0, 0.0, 50.0, 100.0).to_path();
    for (outer, inner) in [
        (left_half.clone(), diamond.clone()),
        (diamond.clone(), left_half.clone()),
    ] {
        let shown = page_with(vec![group(
            outer,
            vec![group(inner, vec![red_square(0.0, 0.0, 100.0)])],
        )]);
        assert_eq!(shown.pixel(30, 50), [255, 0, 0, 255]);
        assert_eq!(shown.pixel(70, 50), [255; 4], "outside the left half");
        assert_eq!(shown.pixel(12, 12), [255; 4], "outside the diamond");
    }
    let rectangles = page_with(vec![group(
        Rect::new(10.0, 10.0, 40.0, 40.0).to_path(),
        vec![group(
            Rect::new(30.0, 30.0, 60.0, 60.0).to_path(),
            vec![red_square(0.0, 0.0, 100.0)],
        )],
    )]);
    assert_eq!(rectangles.pixel(40, 40), [255, 0, 0, 255]);
    assert_eq!(rectangles.pixel(20, 20), [255; 4]);
    assert_eq!(rectangles.pixel(70, 70), [255; 4]);
}

#[test]
fn shadows_are_offset_tinted_and_soft() {
    let shadow = |blur| {
        page_with(vec![Op::Shadow {
            ops: vec![red_square(20.0, 20.0, 40.0)],
            color: Color::rgb(0, 0, 255),
            offset: (10.0, 10.0),
            blur,
        }])
    };
    let sharp = shadow(0.0);
    assert_eq!(sharp.pixel(25, 25), [255; 4]);
    assert_eq!(sharp.pixel(50, 50), [0, 0, 255, 255]);
    assert_eq!(sharp.pixel(66, 66), [0, 0, 255, 255]);
    let soft = shadow(12.0);
    let edge = soft.pixel(30, 50)[0];
    assert!((90..=165).contains(&edge), "half way at the edge: {edge}");
    assert!(soft.pixel(50, 50)[0] < 10);
    let (near, far) = (soft.pixel(24, 50)[0], soft.pixel(8, 50)[0]);
    assert!(
        edge < near && near < far && far > 250,
        "{edge} {near} {far}"
    );
}

#[test]
fn pattern_fills_repeat() {
    let fill = pattern::fill("dkVert", Color::BLACK, Color::WHITE);
    let shown = page_with(vec![Op::Path {
        path: Rect::new(0.0, 0.0, 96.0, 96.0).to_path().unwrap(),
        fill,
        even_odd: false,
        stroke: None,
    }]);
    let row: Vec<bool> = (0..96).map(|x| shown.pixel(x, 50)[0] < 128).collect();
    let dark = row.iter().filter(|d| **d).count();
    assert!((40..=56).contains(&dark), "{dark}");
    assert_eq!(row[..24], row[24..48]);
}

#[test]
fn recoloring_keeps_alpha() {
    let picture = ImageData {
        width: 2,
        height: 1,
        rgba: vec![255, 0, 0, 100, 255, 255, 255, 255],
    };
    let gray = picture.recolored(&image::Recolor::Grayscale);
    assert_eq!(gray.rgba, [54, 54, 54, 100, 255, 255, 255, 255]);
    let duotone = image::Recolor::Duotone(Color::rgb(10, 20, 30), Color::rgb(200, 210, 220));
    assert_eq!(picture.recolored(&duotone).rgba[4..], [200, 210, 220, 255]);
    let washout = image::Recolor::Luminance {
        brightness: 0.7,
        contrast: -0.7,
    };
    assert!(picture.recolored(&washout).rgba[1] > 200);
    assert_eq!(picture.without_color(Color::WHITE).rgba[7], 0);
}

#[test]
fn decodes_common_picture_formats() {
    let mut picture = ::image::RgbImage::new(4, 2);
    picture.put_pixel(1, 1, ::image::Rgb([255, 0, 0]));
    for format in [
        ::image::ImageFormat::Gif,
        ::image::ImageFormat::Bmp,
        ::image::ImageFormat::Tiff,
        ::image::ImageFormat::WebP,
    ] {
        let mut bytes = std::io::Cursor::new(Vec::new());
        picture.write_to(&mut bytes, format).unwrap();
        let bytes = bytes.into_inner();
        let decoded = ImageData::decode(&bytes).unwrap_or_else(|e| panic!("{format:?}: {e}"));
        assert_eq!((decoded.width, decoded.height), (4, 2), "{format:?}");
        assert_eq!(decoded.rgba[20..24], [255, 0, 0, 255], "{format:?}");
        for cut in [3, 10, bytes.len() / 2] {
            // A truncated file is an error or a partial picture, never a panic.
            let _ = ImageData::decode(&bytes[..cut]);
        }
    }
    assert!(ImageData::decode(b"nothing known").is_err());
}

#[test]
fn symbol_fonts_are_drawn_without_the_font() {
    let book = FontBook::bundled_only();
    let symbol = TextStyle {
        family: "Symbol".into(),
        ..style()
    };
    // Bundled Noto Sans has the bullet and the Greek letter, but no private codes.
    let runs = [TextRun::new("\u{f0b7}a", symbol)];
    let layout = layout_paragraph(&book, &runs, &ParagraphOptions::default());
    assert_eq!(layout.lines[0].range, 0..4);
    let mut page = Page::new(10.0, 10.0);
    layout.draw(0.0, 0.0, &mut page.ops);
    assert_eq!(page.text(), "\u{2022}\u{3b1}");
    let Op::Glyphs(run) = &page.ops[0] else {
        panic!("text expected");
    };
    assert!(run.glyphs.iter().all(|g| g.id != 0));
}

#[test]
fn an_emoji_leaves_no_wide_gap() {
    let book = FontBook::shared();
    let run = [TextRun::new("\u{1f680}a", style())];
    let layout = layout_paragraph(book, &run, &ParagraphOptions::default());
    let mut ops = Vec::new();
    layout.draw(0.0, 0.0, &mut ops);
    let Op::Glyphs(emoji) = &ops[0] else {
        panic!("text expected");
    };
    // Only fonts that draw emoji as pictures are adjusted.
    if let Some((_, place)) = emoji.face.bitmap(emoji.glyphs[0].id) {
        let gap = emoji.glyphs[0].advance / emoji.size - place.x - place.w;
        assert!((0.0..0.15).contains(&gap), "{gap}");
    }
}

#[test]
fn parses_colors() {
    assert_eq!(Color::from_hex("#0A141E"), Some(Color::rgb(10, 20, 30)));
    assert_eq!(Color::from_hex("800A141E").map(|c| c.a), Some(128));
    assert_eq!(Color::from_hex("red"), None);
}

/// Draws the picture file `COWORK_RENDER_PICTURE` to `COWORK_RENDER_SAMPLE`.
#[test]
#[ignore = "writes a picture for manual review"]
fn sample_picture() {
    let (Ok(from), Ok(to)) = (
        std::env::var("COWORK_RENDER_PICTURE"),
        std::env::var("COWORK_RENDER_SAMPLE"),
    ) else {
        return;
    };
    let image = ImageData::decode(&std::fs::read(from).unwrap()).unwrap();
    println!("{image:?}");
    let page = RasterPage {
        width: image.width,
        height: image.height,
        rgba: image.rgba,
    };
    std::fs::write(to, encode_png(&page).unwrap()).unwrap();
}

/// Prints how long a page of text takes. Run it with `--ignored --nocapture`.
#[test]
#[ignore = "prints timings for manual review"]
fn text_page_speed() {
    let book = FontBook::shared();
    let words = "The quick brown fox jumps over the lazy dog while seven wizards brew coffee. ";
    let body = TextStyle {
        family: "Calibri".into(),
        ..TextStyle::default()
    };
    let bold = TextStyle {
        bold: true,
        ..body.clone()
    };
    let build = || {
        let mut page = Page::new(612.0, 792.0);
        let mut y = 54.0;
        while y < 700.0 {
            let runs = [
                TextRun::new(words, bold.clone()),
                TextRun::new(words.repeat(6), body.clone()),
            ];
            let options = ParagraphOptions {
                width: 504.0,
                align: Align::Justify,
                ..Default::default()
            };
            let layout = layout_paragraph(book, &runs, &options);
            layout.draw(54.0, y, &mut page.ops);
            y += layout.height + 6.0;
        }
        page
    };
    // A sheet: many short, clipped cells.
    let cells = || {
        let mut page = Page::new(792.0, 612.0);
        for row in 0..38 {
            for column in 0..11 {
                let (x, y) = (column as f32 * 72.0, row as f32 * 16.0);
                let area = Rect::new(x, y, 72.0, 16.0);
                let mut ops = Vec::new();
                layout_paragraph(
                    book,
                    &[TextRun::new(
                        format!("Cell {row},{column} overflowing"),
                        body.clone(),
                    )],
                    &ParagraphOptions::default(),
                )
                .draw(x + 2.0, y + 2.0, &mut ops);
                page.ops.push(Op::Group {
                    transform: Transform::identity(),
                    clip: area.to_path(),
                    opacity: 1.0,
                    ops,
                });
            }
        }
        page
    };
    for (name, build) in [
        ("text", &build as &dyn Fn() -> Page),
        ("cells", &cells as &dyn Fn() -> Page),
    ] {
        build();
        let start = std::time::Instant::now();
        let page = build();
        let laid_out = start.elapsed();
        let start = std::time::Instant::now();
        let raster = rasterize(&page, RasterOptions::default()).unwrap();
        let drawn = start.elapsed();
        let start = std::time::Instant::now();
        let png = encode_png(&raster).unwrap();
        println!(
            "{name}: layout {laid_out:?}, draw {drawn:?}, png {:?} ({} KB)",
            start.elapsed(),
            png.len() / 1024
        );
    }
}

/// Writes a sample page to `COWORK_RENDER_SAMPLE` for checking by eye.
#[test]
#[ignore = "writes a picture for manual review"]
fn sample_page() {
    let Ok(path) = std::env::var("COWORK_RENDER_SAMPLE") else {
        return;
    };
    let book = FontBook::shared();
    let mut page = Page::new(400.0, 330.0);
    let mut y = 10.0;
    let mut add = |runs: &[TextRun], options: ParagraphOptions| {
        let options = ParagraphOptions {
            width: 380.0,
            ..options
        };
        let layout = layout_paragraph(book, runs, &options);
        layout.draw(10.0, y, &mut page.ops);
        y += layout.height + 6.0;
    };
    let base = |family: &str| TextStyle {
        family: family.into(),
        size: 13.0,
        ..TextStyle::default()
    };
    for family in ["Calibri", "Aptos", "Cambria", "Times New Roman"] {
        let bold = TextStyle {
            bold: true,
            underline: true,
            ..base(family)
        };
        let italic = TextStyle {
            italic: true,
            highlight: Some(Color::rgb(255, 240, 130)),
            ..base(family)
        };
        add(
            &[
                TextRun::new(format!("{family}: office affluent "), base(family)),
                TextRun::new("bold underline", bold),
                TextRun::new(" and ", base(family)),
                TextRun::new("italic", italic),
            ],
            ParagraphOptions::default(),
        );
    }
    let text = "Justified text spreads its words so that both edges line up, apart from the last line of the paragraph.";
    add(
        &[TextRun::new(text, base("Georgia"))],
        ParagraphOptions {
            align: Align::Justify,
            ..Default::default()
        },
    );
    let mixed = "\u{65e5}\u{672c}\u{8a9e} \u{d55c}\u{ad6d}\u{c5b4} \u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{627}\u{644}\u{639}\u{631}\u{628}\u{64a}\u{629} \u{1f680}\u{2705} \u{3b1}\u{3b2}";
    add(
        &[TextRun::new(mixed, base("Arial"))],
        ParagraphOptions::default(),
    );
    add(
        &[TextRun::new("Chapter one\t12", base("Arial"))],
        ParagraphOptions {
            tabs: vec![TabStop {
                position: 380.0,
                align: TabAlign::Right,
                leader: Some('.'),
            }],
            ..Default::default()
        },
    );
    let options = RasterOptions {
        scale: 2.0,
        ..Default::default()
    };
    let png = encode_png(&rasterize(&page, options).unwrap()).unwrap();
    std::fs::write(path, png).unwrap();
}
