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

#[test]
fn parses_colors() {
    assert_eq!(Color::from_hex("#0A141E"), Some(Color::rgb(10, 20, 30)));
    assert_eq!(Color::from_hex("800A141E").map(|c| c.a), Some(128));
    assert_eq!(Color::from_hex("red"), None);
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
