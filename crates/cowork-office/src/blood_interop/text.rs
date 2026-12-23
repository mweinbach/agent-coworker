//! Fixtures for `blood/drawing_text`: paragraphs, and how they are laid out here.
//!
//! The checked in ones use the bundled Noto Sans. Those with the fonts of this computer are written to
//! `target/drawing_text/` when `COWORK_WRITE_TEXT_CASES` is set, and the Blood tests also compare them when they are there.

use serde_json::{Value, json};

use super::expect;
use crate::render::fonts::FontBook;
use crate::render::text::{
    Align, InlineObject, LineHeight, ParagraphLayout, ParagraphOptions, TabAlign, TabStop, TextRun,
    TextStyle, layout_paragraph, measure,
};
use crate::render::{Color, Op};

const LOREM: &str = "The quick brown fox jumps over the lazy dog, while seven wizards brew coffee (black) for \
    12.50 \u{20ac} \u{2014} an office-affluent \u{201c}first\u{201d} file/path well-known e\u{301}te\u{301}.";
const HEBREW: &str = "\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{5e2}\u{5d5}\u{5dc}\u{5dd}";
const ARABIC: &str =
    "\u{627}\u{644}\u{639}\u{631}\u{628}\u{64a}\u{629} \u{645}\u{631}\u{62d}\u{628}\u{627}";
const JAPANESE: &str = "\u{65e5}\u{672c}\u{8a9e}\u{306e}\u{6587}\u{7ae0}\u{3067}\u{3059}\u{3002}\u{300c}\u{30c6}\u{30b9}\u{30c8}\u{300d}\u{ff01}";
const HINDI: &str = "\u{939}\u{93f}\u{928}\u{94d}\u{926}\u{940} \u{915}\u{94d}\u{937}\u{924}\u{94d}\u{930}\u{93f}\u{92f}";
const THAI: &str = "\u{e2a}\u{e27}\u{e31}\u{e2a}\u{e14}\u{e35}\u{e0a}\u{e32}\u{e27}\u{e42}\u{e25}\u{e01} \u{e19}\u{e49}\u{e33}";
const EMOJI: &str =
    "a\u{1f680}b \u{2705} \u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} \u{1f1e9}\u{1f1ea}";

/// Numbers are compared with a tolerance, so more digits are of no use.
fn short(n: f32) -> f64 {
    let n = (f64::from(n) * 1000.0).round() / 1000.0;
    if n == 0.0 { 0.0 } else { n }
}

fn numbers(all: &[f32]) -> Vec<f64> {
    all.iter().map(|n| short(*n)).collect()
}

fn align(a: Align) -> &'static str {
    match a {
        Align::Left => "left",
        Align::Center => "center",
        Align::Right => "right",
        Align::Justify => "justify",
    }
}

fn run_json(run: &TextRun) -> Value {
    let s = &run.style;
    json!({
        "text": run.text, "family": s.family, "asian": s.east_asian_family, "size": s.size,
        "bold": s.bold, "italic": s.italic, "underline": s.underline, "strike": s.strike, "highlight": s.highlight.is_some(),
        "shift": s.baseline_shift, "spacing": s.letter_spacing, "kerning": s.kerning, "link": s.link,
        "object": run.object.map(|o| [o.width, o.height]),
    })
}

fn options_json(o: &ParagraphOptions) -> Value {
    let (kind, height) = match o.line_height {
        LineHeight::Multiple(n) => ("multiple", n),
        LineHeight::Exact(n) => ("exact", n),
        LineHeight::AtLeast(n) => ("atLeast", n),
    };
    let tabs: Vec<_> = o
        .tabs
        .iter()
        .map(|t| {
            let align = match t.align {
                TabAlign::Left => "left",
                TabAlign::Center => "center",
                TabAlign::Right => "right",
                TabAlign::Decimal => "decimal",
            };
            json!([t.position, align, t.leader.map(|c| c as u32)])
        })
        .collect();
    json!({
        "width": o.width.is_finite().then_some(o.width), "align": align(o.align), "indent": o.indent,
        "first": o.first_line_indent, "right": o.indent_right, "lineHeight": [kind, height], "tabs": tabs,
        "defaultTab": o.default_tab, "rtl": o.right_to_left,
    })
}

fn layout_json(layout: &ParagraphLayout) -> Value {
    let lines: Vec<_> = layout
        .lines
        .iter()
        .map(|l| {
            let clusters: Vec<_> = l
                .clusters
                .iter()
                .map(|c| {
                    json!([
                        c.range.start,
                        c.range.end,
                        short(c.x),
                        short(c.width),
                        u8::from(c.right_to_left)
                    ])
                })
                .collect();
            let objects: Vec<_> = l
                .objects
                .iter()
                .map(|o| numbers(&[o.rect.x, o.rect.y, o.rect.w, o.rect.h]))
                .collect();
            json!({
                "bytes": [l.range.start, l.range.end],
                "place": numbers(&[l.top, l.height, l.baseline, l.x, l.width]),
                "clusters": clusters, "objects": objects,
            })
        })
        .collect();
    let mut ops = Vec::new();
    layout.draw(3.0, 5.0, &mut ops);
    let ops: Vec<_> = ops
        .iter()
        .map(|op| match op {
            Op::Glyphs(run) => {
                let glyphs: Vec<_> = run
                    .glyphs
                    .iter()
                    .map(|g| json!([g.id, short(g.x), short(g.y), short(g.advance), g.text]))
                    .collect();
                json!({
                    "family": run.face.family, "text": run.text, "glyphs": glyphs,
                    "place": numbers(&[run.x, run.y, run.width, run.size]),
                })
            }
            Op::Link { rect, .. } => json!({ "link": numbers(&[rect.x, rect.y, rect.w, rect.h]) }),
            Op::Path { path, .. } => {
                let b = path.bounds();
                json!({ "path": numbers(&[b.left(), b.top(), b.right(), b.bottom()]) })
            }
            _ => Value::Null,
        })
        .collect();
    json!({ "size": numbers(&[layout.width, layout.height]), "lines": lines, "ops": ops })
}

/// One case for each line, so that changes are easy to see.
fn write_cases(book: &FontBook, cases: &[(String, Vec<TextRun>, ParagraphOptions)]) -> String {
    let mut out = String::from("[\n");
    for (i, (name, runs, options)) in cases.iter().enumerate() {
        let case = json!({
            "name": name, "runs": runs.iter().map(run_json).collect::<Vec<_>>(), "options": options_json(options),
            "layout": layout_json(&layout_paragraph(book, runs, options)),
        });
        out.push_str(&case.to_string());
        out.push_str(if i + 1 < cases.len() { ",\n" } else { "\n" });
    }
    out.push_str("]\n");
    out
}

fn style(family: &str) -> TextStyle {
    TextStyle {
        family: family.into(),
        size: 12.0,
        ..TextStyle::default()
    }
}

fn plain_options() -> ParagraphOptions {
    ParagraphOptions {
        width: 150.0,
        ..ParagraphOptions::default()
    }
}

/// Each text with each of a few options.
fn cases_of(family: &str, texts: &[(&str, &str)]) -> Vec<(String, Vec<TextRun>, ParagraphOptions)> {
    let mut out = Vec::new();
    for (name, text) in texts {
        let run = |style| vec![TextRun::new(*text, style)];
        let base = style(family);
        let mut add =
            |kind: &str, runs, options| out.push((format!("{name}, {kind}"), runs, options));
        add("one line", run(base.clone()), ParagraphOptions::default());
        for a in [Align::Left, Align::Center, Align::Right, Align::Justify] {
            for rtl in [false, true] {
                let options = ParagraphOptions {
                    align: a,
                    right_to_left: rtl,
                    ..plain_options()
                };
                add(&format!("{} {rtl}", align(a)), run(base.clone()), options);
            }
        }
        let spaced = TextStyle {
            letter_spacing: 1.5,
            kerning: false,
            bold: true,
            ..base.clone()
        };
        add("spaced", run(spaced), plain_options());
        let italic = TextStyle {
            italic: true,
            size: 17.5,
            ..base.clone()
        };
        add(
            "italic",
            run(italic),
            ParagraphOptions {
                width: 90.0,
                ..plain_options()
            },
        );
        add(
            "narrow",
            run(base),
            ParagraphOptions {
                width: 9.0,
                ..plain_options()
            },
        );
    }
    out
}

/// What needs more than a text: several runs, tabs, objects, and heights of lines.
fn special_cases() -> Vec<(String, Vec<TextRun>, ParagraphOptions)> {
    let base = style("Noto Sans");
    let run = |text: &str| TextRun::new(text, base.clone());
    let mut out = Vec::new();
    let mut add = |name: &str, runs, options| out.push((name.to_owned(), runs, options));

    let fancy = TextStyle {
        bold: true,
        underline: true,
        strike: true,
        highlight: Some(Color::rgb(255, 255, 0)),
        link: Some("https://example.com".into()),
        ..base.clone()
    };
    let small = TextStyle {
        size: 7.0,
        baseline_shift: 5.0,
        ..base.clone()
    };
    let low = TextStyle {
        size: 7.0,
        baseline_shift: -3.0,
        ..base.clone()
    };
    let large = TextStyle {
        size: 30.0,
        italic: true,
        ..base.clone()
    };
    let mixed = vec![
        run("Runs of one wo"),
        TextRun::new("rd and more words ", fancy.clone()),
        TextRun::new("2", small),
        TextRun::new("i", low),
        run(""),
        TextRun::new(" big", large),
        TextRun::new("  end  ", fancy),
    ];
    for (name, height) in [
        ("one", LineHeight::Multiple(1.0)),
        ("one and a half", LineHeight::Multiple(1.5)),
        ("tight", LineHeight::Multiple(0.7)),
        ("exact", LineHeight::Exact(14.0)),
        ("at least", LineHeight::AtLeast(20.0)),
    ] {
        for a in [Align::Left, Align::Justify] {
            let options = ParagraphOptions {
                line_height: height,
                align: a,
                indent: 12.0,
                first_line_indent: -8.0,
                indent_right: 6.5,
                ..plain_options()
            };
            add(
                &format!("runs, {name}, {}", align(a)),
                mixed.clone(),
                options,
            );
        }
    }

    let object =
        |id, width, height| TextRun::object(InlineObject { id, width, height }, base.clone());
    let objects = vec![
        run("before "),
        object(1, 40.0, 30.0),
        run(" and "),
        object(2, 200.0, 8.0),
        object(3, 10.0, 10.0),
        run("after"),
    ];
    for height in [LineHeight::Multiple(1.2), LineHeight::Exact(12.0)] {
        let options = ParagraphOptions {
            line_height: height,
            ..plain_options()
        };
        add(&format!("objects {height:?}"), objects.clone(), options);
    }
    add(
        "only an object",
        vec![object(1, 40.0, 30.0)],
        plain_options(),
    );

    let stop = |position, align, leader| TabStop {
        position,
        align,
        leader,
    };
    let stops = vec![
        stop(40.0, TabAlign::Left, None),
        stop(90.0, TabAlign::Center, Some('_')),
        stop(160.0, TabAlign::Decimal, None),
        stop(220.0, TabAlign::Right, Some('.')),
    ];
    for (name, text) in [
        (
            "table",
            "a\tmiddle\t12.5\t9\nlong first column\tx\t1,234.75\tlast\n\t\t.5\t",
        ),
        ("many", "\t\t\t\t\t\tfar\taway"),
        (
            "wrapped",
            "Some words that go on and on\tthen a tab and more words\t7.25 to wrap",
        ),
        ("spaces", "a \t b  \t  3 \t c "),
    ] {
        for width in [f32::INFINITY, 240.0, 100.0] {
            let options = ParagraphOptions {
                width,
                tabs: stops.clone(),
                ..plain_options()
            };
            add(&format!("tabs, {name}, {width}"), vec![run(text)], options);
            let options = ParagraphOptions {
                width,
                default_tab: 25.0,
                indent: 10.0,
                first_line_indent: 7.0,
                ..plain_options()
            };
            add(
                &format!("default tabs, {name}, {width}"),
                vec![run(text)],
                options,
            );
        }
    }
    let split = vec![
        run("1"),
        TextRun::new(
            "2.",
            TextStyle {
                bold: true,
                ..base.clone()
            },
        ),
        run("5\tx"),
    ];
    let mut first = vec![run("\t")];
    first.extend(split);
    add(
        "tabs over runs",
        first,
        ParagraphOptions {
            tabs: stops[2..].to_vec(),
            ..plain_options()
        },
    );

    add(
        "empty",
        vec![],
        ParagraphOptions {
            empty_style: TextStyle {
                size: 20.0,
                ..base.clone()
            },
            ..plain_options()
        },
    );
    add("empty run", vec![run("")], plain_options());
    for text in [
        "\n",
        "a\n",
        "\na",
        "a\n\n\nb",
        "a\r\nb\rc",
        "a\u{b}b\u{c}c",
        "   ",
        " a  b   c    ",
        "a\u{a0}b\u{a0}c d\u{2003}e",
    ] {
        add(
            &format!("breaks {text:?}"),
            vec![run(text)],
            ParagraphOptions {
                width: 20.0,
                ..plain_options()
            },
        );
    }
    for family in ["Symbol", "Wingdings"] {
        let symbols = TextStyle {
            family: family.into(),
            ..base.clone()
        };
        add(
            family,
            vec![TextRun::new("\u{f0b7}a\u{f0a7} \u{f0fc}bG", symbols)],
            plain_options(),
        );
    }
    out
}

/// Where a long text is broken for many widths, which shows lines that only just fit.
fn widths(book: &FontBook, family: &str, count: u16) -> String {
    let words = LOREM.repeat(3);
    let run = [TextRun::new(words.as_str(), style(family))];
    let mut all = Vec::new();
    for i in 0..count {
        // Also widths that are exactly those of a text.
        let end = usize::from(i) % 90 + 1;
        let start: String = words.chars().take(end).collect();
        let width = if i % 2 == 0 {
            measure(book, &start, &run[0].style)
        } else {
            20.0 + f32::from(i) * 0.731 % 450.0
        };
        let layout = layout_paragraph(
            book,
            &run,
            &ParagraphOptions {
                width,
                ..ParagraphOptions::default()
            },
        );
        all.push(json!([
            f64::from(width),
            layout.lines.iter().map(|l| l.range.end).collect::<Vec<_>>()
        ]));
    }
    format!(
        "{}\n",
        json!({ "text": words, "family": family, "widths": all })
    )
}

#[test]
fn paragraphs() {
    let book = FontBook::bundled_only();
    let greek = "\u{39a}\u{3b1}\u{3bb}\u{3b7}\u{3bc}\u{3ad}\u{3c1}\u{3b1} \u{43f}\u{440}\u{438}\u{432}\u{435}\u{442} \u{43c}\u{438}\u{440}";
    let turned = format!("abc {HEBREW} 12.5 (x) {ARABIC}!");
    // The bundled font lacks most of these, which are drawn as boxes then.
    let texts = [
        ("Latin", LOREM),
        ("Greek and Cyrillic", greek),
        ("both ways", &turned),
        ("Japanese", JAPANESE),
    ];
    let mut cases = cases_of("Noto Sans", &texts);
    cases.extend(special_cases());
    expect(
        "drawing_text",
        "paragraphs.json",
        write_cases(&book, &cases),
    );
    expect(
        "drawing_text",
        "widths.json",
        widths(&book, "Noto Sans", 600),
    );
}

/// The same with the fonts that are installed here.
#[test]
fn paragraphs_with_installed_fonts() {
    if std::env::var_os("COWORK_WRITE_TEXT_CASES").is_none() {
        return;
    }
    let turned = format!("abc {HEBREW} 12.5 (x) {ARABIC}!");
    let all = format!("{JAPANESE} {HINDI} abc {HEBREW} {THAI} {EMOJI}");
    let texts = [
        ("Latin", LOREM),
        ("Hebrew", HEBREW),
        ("Arabic", ARABIC),
        ("both ways", &turned),
        ("Japanese", JAPANESE),
        ("Hindi", HINDI),
        ("Thai", THAI),
        ("emoji", EMOJI),
        ("all", &all),
    ];
    let mut cases = Vec::new();
    for family in ["Arial", "Calibri", "Times New Roman", "Helvetica Neue"] {
        for (name, runs, options) in cases_of(family, &texts) {
            cases.push((format!("{family}: {name}"), runs, options));
        }
    }
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/drawing_text");
    std::fs::create_dir_all(&folder).expect("make the folder");
    std::fs::write(
        folder.join("installed.json"),
        write_cases(FontBook::shared(), &cases),
    )
    .expect("write the cases");
    std::fs::write(
        folder.join("widths.json"),
        widths(FontBook::shared(), "Calibri", 6000),
    )
    .expect("write the widths");
}
