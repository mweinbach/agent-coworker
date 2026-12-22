//! Text: paragraphs, runs, and their formatting.

use serde_json::{Value, json};

use super::{Args, Editor};
use crate::slides::deck::{paragraph_text, shape_tree};
use crate::slides::xml::{Element, Node, XmlDoc};

const MAX_TEXT: usize = 200_000;
const MAX_PARAGRAPHS: usize = 5_000;

pub(super) const RUN_CHILDREN: [&str; 18] = [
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
];
const FILLS: [&str; 6] = [
    "noFill",
    "solidFill",
    "gradFill",
    "blipFill",
    "pattFill",
    "grpFill",
];
pub(super) const BULLETS: [&str; 4] = ["buNone", "buAutoNum", "buChar", "buBlip"];
pub(super) const PARAGRAPH_ORDER: [&str; 17] = [
    "lnSpc",
    "spcBef",
    "spcAft",
    "buClrTx",
    "buClr",
    "buSzTx",
    "buSzPct",
    "buSzPts",
    "buFontTx",
    "buFont",
    "buNone",
    "buAutoNum",
    "buChar",
    "buBlip",
    "tabLst",
    "defRPr",
    "extLst",
];

/// The names that may come before `name` in a paragraph's settings.
fn before(name: &str) -> &'static [&'static str] {
    let end = PARAGRAPH_ORDER.iter().position(|n| *n == name).unwrap_or(0);
    &PARAGRAPH_ORDER[..end]
}

/// Character formatting. Fields left out stay as they are.
#[derive(Debug, Clone, Default)]
pub struct RunFormat {
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    strike: Option<bool>,
    size: Option<f32>,
    color: Option<Element>,
    highlight: Option<Element>,
    font: Option<String>,
    baseline: Option<i32>,
    link: Option<String>,
    /// The link as the file writes it. Empty removes a link.
    resolved: Option<Option<Element>>,
}

impl RunFormat {
    pub fn read(args: &Args<'_>) -> Result<Self, String> {
        let size = args.number("size")?;
        if size.is_some_and(|s| !(1.0..=4000.0).contains(&s)) {
            return Err("'size' must be between 1 and 4000 points.".into());
        }
        let baseline = args.choice("script", &["super", "sub", "normal"])?;
        let highlight = match args.text("highlight")? {
            Some("none") => Some(Element::new("none")),
            Some(_) => args.color("highlight")?,
            None => None,
        };
        Ok(Self {
            bold: args.flag("bold")?,
            italic: args.flag("italic")?,
            underline: args.flag("underline")?,
            strike: args.flag("strike")?,
            size,
            color: args.color("color")?,
            highlight,
            font: args.text("font")?.map(str::to_owned),
            baseline: baseline.map(|b| match b {
                "super" => 30_000,
                "sub" => -25_000,
                _ => 0,
            }),
            link: args.text("link")?.map(|l| l.trim().to_owned()),
            resolved: None,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.bold.is_none()
            && self.italic.is_none()
            && self.underline.is_none()
            && self.strike.is_none()
            && self.size.is_none()
            && self.color.is_none()
            && self.highlight.is_none()
            && self.font.is_none()
            && self.baseline.is_none()
            && self.link.is_none()
    }

    /// Fields set here win over `base`.
    fn over(&self, base: &Self) -> Self {
        let own = self.clone();
        let base = base.clone();
        Self {
            bold: own.bold.or(base.bold),
            italic: own.italic.or(base.italic),
            underline: own.underline.or(base.underline),
            strike: own.strike.or(base.strike),
            size: own.size.or(base.size),
            color: own.color.or(base.color),
            highlight: own.highlight.or(base.highlight),
            font: own.font.or(base.font),
            baseline: own.baseline.or(base.baseline),
            link: own.link.or(base.link),
            resolved: own.resolved.or(base.resolved),
        }
    }

    /// Writes the formatting into run properties.
    pub fn write(&self, properties: &mut Element) {
        let mut set = |name: &str, value: Option<bool>, on: &str, off: &str| {
            if let Some(value) = value {
                properties.set(name, if value { on } else { off });
            }
        };
        set("b", self.bold, "1", "0");
        set("i", self.italic, "1", "0");
        set("u", self.underline, "sng", "none");
        set("strike", self.strike, "sngStrike", "noStrike");
        if let Some(size) = self.size {
            properties.set("sz", format!("{:.0}", size * 100.0));
        }
        if let Some(baseline) = self.baseline {
            properties.set("baseline", baseline.to_string());
        }
        if let Some(color) = &self.color {
            properties.remove_any(&FILLS);
            let mut fill = Element::new("a:solidFill");
            fill.push(color.clone());
            properties.insert_after(&["ln"], fill);
        }
        if let Some(color) = &self.highlight {
            properties.remove("highlight");
            if !color.is("none") {
                let mut highlight = Element::new("a:highlight");
                highlight.push(color.clone());
                properties.insert_after(&RUN_CHILDREN[..9], highlight);
            }
        }
        if let Some(font) = &self.font {
            let font = match font.as_str() {
                "heading" => "+mj-lt",
                "body" => "+mn-lt",
                own => own,
            };
            for (name, before) in [("latin", 14), ("cs", 16)] {
                properties.remove(name);
                let e = Element::new(format!("a:{name}").as_str()).with(&[("typeface", font)]);
                if name == "latin" || !font.starts_with('+') {
                    properties.insert_after(&RUN_CHILDREN[..before], e);
                }
            }
        }
        if let Some(link) = &self.resolved {
            properties.remove("hlinkClick");
            if let Some(link) = link {
                properties.insert_after(&RUN_CHILDREN, link.clone());
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Mark {
    None,
    Dot,
    Character(String),
    Number(String),
}

/// Paragraph formatting. Fields left out stay as they are.
#[derive(Debug, Clone, Default)]
pub struct ParagraphFormat {
    align: Option<String>,
    level: Option<usize>,
    bullet: Option<Mark>,
    line_spacing: Option<f32>,
    space_before: Option<f32>,
    space_after: Option<f32>,
}

impl ParagraphFormat {
    pub fn read(args: &Args<'_>) -> Result<Self, String> {
        let align = args.choice("align", &["left", "center", "right", "justify"])?;
        let level = args.count("level")?;
        if level.is_some_and(|l| !(1..=9).contains(&l)) {
            return Err("'level' must be between 1 and 9.".into());
        }
        let bullet = match args.get("bullet") {
            None => None,
            Some(Value::Bool(false)) => Some(Mark::None),
            Some(Value::Bool(true)) => Some(Mark::Dot),
            Some(Value::String(text)) => Some(match text.as_str() {
                "none" => Mark::None,
                "number" => Mark::Number("arabicPeriod".into()),
                "letter" => Mark::Number("alphaLcPeriod".into()),
                "roman" => Mark::Number("romanUcPeriod".into()),
                own if own.chars().count() <= 2 && !own.is_empty() => Mark::Character(own.into()),
                _ => {
                    return Err(
                        "'bullet' must be true, false, 'number', 'letter', 'roman', or one character."
                            .into(),
                    );
                }
            }),
            Some(_) => return Err("'bullet' must be true, false, or text.".into()),
        };
        let line_spacing = args.size("line_spacing")?;
        if line_spacing.is_some_and(|s| !(0.1..=10.0).contains(&s)) {
            return Err("'line_spacing' counts lines, such as 1.2.".into());
        }
        Ok(Self {
            align: align.map(|a| {
                match a {
                    "center" => "ctr",
                    "right" => "r",
                    "justify" => "just",
                    _ => "l",
                }
                .to_owned()
            }),
            level,
            bullet,
            line_spacing,
            space_before: args.size("space_before")?,
            space_after: args.size("space_after")?,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.align.is_none()
            && self.level.is_none()
            && self.bullet.is_none()
            && self.line_spacing.is_none()
            && self.space_before.is_none()
            && self.space_after.is_none()
    }

    fn over(&self, base: &Self) -> Self {
        let own = self.clone();
        let base = base.clone();
        Self {
            align: own.align.or(base.align),
            level: own.level.or(base.level),
            bullet: own.bullet.or(base.bullet),
            line_spacing: own.line_spacing.or(base.line_spacing),
            space_before: own.space_before.or(base.space_before),
            space_after: own.space_after.or(base.space_after),
        }
    }

    /// Writes the formatting into a paragraph.
    pub fn write(&self, p: &mut Element) {
        if self.is_empty() {
            return;
        }
        let properties = p.ensure("a:pPr", &[]);
        if let Some(align) = &self.align {
            properties.set("algn", align.as_str());
        }
        if let Some(level) = self.level {
            // Own margins would override the level's.
            properties.unset("marL");
            properties.unset("indent");
            if level == 1 {
                properties.unset("lvl");
            } else {
                properties.set("lvl", (level - 1).to_string());
            }
        }
        let mut spacing = |name: &str, unit: &str, value: Option<f32>, scale: f32| {
            if let Some(value) = value {
                let mut e = Element::new(format!("a:{name}").as_str());
                let amount = format!("{:.0}", value * scale);
                e.push(Element::new(unit).with(&[("val", &amount)]));
                properties.remove(name);
                properties.insert_after(before(name), e);
            }
        };
        spacing("lnSpc", "a:spcPct", self.line_spacing, 100_000.0);
        spacing("spcBef", "a:spcPts", self.space_before, 100.0);
        spacing("spcAft", "a:spcPts", self.space_after, 100.0);
        if let Some(mark) = &self.bullet {
            properties.remove_any(&BULLETS);
            let own = match mark {
                Mark::None => Element::new("a:buNone"),
                Mark::Dot => Element::new("a:buChar").with(&[("char", "•")]),
                Mark::Character(c) => Element::new("a:buChar").with(&[("char", c)]),
                Mark::Number(kind) => Element::new("a:buAutoNum").with(&[("type", kind)]),
            };
            if *mark == Mark::None {
                properties.set("marL", "0");
                properties.set("indent", "0");
            } else {
                properties.remove_any(&["buFontTx", "buFont"]);
                let font = if matches!(mark, Mark::Number(_)) {
                    "+mj-lt"
                } else {
                    "Arial"
                };
                properties.insert_after(
                    before("buFont"),
                    Element::new("a:buFont").with(&[("typeface", font)]),
                );
                // A bullet needs room to hang in.
                let hangs = properties.num("indent").is_some_and(|i| i < 0.0);
                if !hangs {
                    let level = properties.num("lvl").unwrap_or(0.0) as u32;
                    properties.set("marL", (285_750 + level * 342_900).to_string());
                    properties.set("indent", "-285750");
                }
            }
            properties.insert_after(before("buNone"), own);
        }
    }
}

#[derive(Debug, Clone)]
struct Piece {
    text: String,
    format: RunFormat,
}

#[derive(Debug, Clone)]
pub struct Paragraph {
    pieces: Vec<Piece>,
    format: ParagraphFormat,
}

/// Reads `text`: a string with one paragraph per line, or a list of paragraphs.
pub fn read_text(value: &Value) -> Result<Vec<Paragraph>, String> {
    let plain = |text: &str, run: &RunFormat, format: &ParagraphFormat| Paragraph {
        pieces: vec![Piece {
            text: text.to_owned(),
            format: run.clone(),
        }],
        format: format.clone(),
    };
    let lines = |text: &str, run: &RunFormat, format: &ParagraphFormat| -> Vec<Paragraph> {
        text.replace("\r\n", "\n")
            .split('\n')
            .map(|line| plain(line, run, format))
            .collect()
    };
    let none = (RunFormat::default(), ParagraphFormat::default());
    let mut out = Vec::new();
    match value {
        Value::String(text) => out = lines(text, &none.0, &none.1),
        Value::Array(list) => {
            for (i, item) in list.iter().enumerate() {
                if let Value::String(text) = item {
                    out.extend(lines(text, &none.0, &none.1));
                    continue;
                }
                let args = Args::of(item, &format!("Paragraph {}", i + 1))?;
                let run = RunFormat::read(&args)?;
                let format = ParagraphFormat::read(&args)?;
                match (args.text("text")?, args.list("runs")?) {
                    (Some(text), None) => out.extend(lines(text, &run, &format)),
                    (None, Some(runs)) => {
                        let mut pieces = Vec::new();
                        for piece in runs {
                            let own = Args::of(piece, "Each run")?;
                            pieces.push(Piece {
                                text: own.need_text("text")?.to_owned(),
                                format: RunFormat::read(&own)?.over(&run),
                            });
                            own.finish()?;
                        }
                        out.push(Paragraph { pieces, format });
                    }
                    _ => return Err("Each paragraph needs either 'text' or 'runs'.".into()),
                }
                args.finish()?;
            }
        }
        _ => {
            return Err(
                "'text' must be a string or a list of paragraphs such as {\"text\": \"…\", \"level\": 2}."
                    .into(),
            );
        }
    }
    let length: usize = out
        .iter()
        .flat_map(|p| p.pieces.iter().map(|r| r.text.len()))
        .sum();
    if length > MAX_TEXT || out.len() > MAX_PARAGRAPHS {
        return Err("The text is too long for one shape.".into());
    }
    if out.is_empty() {
        out.push(plain("", &none.0, &none.1));
    }
    Ok(out)
}

/// Applies formatting that covers all of the text under what each paragraph sets itself.
pub fn with_defaults(text: &mut [Paragraph], run: &RunFormat, paragraph: &ParagraphFormat) {
    for p in text {
        p.format = p.format.over(paragraph);
        for piece in &mut p.pieces {
            piece.format = piece.format.over(run);
        }
    }
}

/// Puts new paragraphs into a text body, keeping the look of the ones they replace.
pub fn write_text(body: &mut Element, text: &[Paragraph]) {
    struct Old {
        level: usize,
        paragraph: Option<Element>,
        run: Option<Element>,
    }
    let old: Vec<Old> = body
        .named("p")
        .map(|p| {
            let run = p
                .elements()
                .filter(|e| matches!(e.local(), "r" | "fld"))
                .find_map(|r| r.child("rPr"))
                .or_else(|| p.child("endParaRPr"));
            Old {
                level: p
                    .child("pPr")
                    .and_then(|e| e.num("lvl"))
                    .map_or(1, |l| l.clamp(0.0, 8.0) as usize + 1),
                paragraph: p.child("pPr").cloned(),
                run: run.cloned().map(|mut run| {
                    run.remove_any(&["hlinkClick", "hlinkMouseOver"]);
                    for name in ["err", "dirty", "smtClean"] {
                        run.unset(name);
                    }
                    run
                }),
            }
        })
        .collect();
    body.remove("p");
    for (i, paragraph) in text.iter().enumerate() {
        // Text starts at the level of the first old paragraph unless it names one. The look comes
        // from the old paragraph in the same place, or else from the last one, at that level.
        let level = paragraph
            .format
            .level
            .or(old.first().map(|l| l.level))
            .unwrap_or(1);
        let same = |l: &&Old| l.level == level;
        let look = old
            .get(i)
            .filter(same)
            .or_else(|| old.iter().rfind(same))
            .or(old.first());
        let has_level = look.is_some_and(|l| l.level == level);
        let mut p = Element::new("a:p");
        if let Some(own) = look.and_then(|l| l.paragraph.clone()) {
            p.push(own);
        }
        let mut format = paragraph.format.clone();
        if has_level {
            format.level = None;
        }
        format.write(&mut p);
        let template = |name: &str| {
            let mut e = Element::new(name);
            if let Some(own) = look.and_then(|l| l.run.as_ref()) {
                e.attrs.clone_from(&own.attrs);
                e.children.clone_from(&own.children);
            }
            if e.attr("lang").is_none() {
                e.attrs.insert(0, ("lang".into(), "en-US".into()));
            }
            e
        };
        let mut wrote = false;
        for piece in &paragraph.pieces {
            for (n, line) in piece.text.split(['\n', '\u{b}']).enumerate() {
                let mut properties = template("a:rPr");
                piece.format.write(&mut properties);
                if n > 0 {
                    let mut br = Element::new("a:br");
                    br.push(properties.clone());
                    p.push(br);
                }
                if line.is_empty() {
                    continue;
                }
                let mut run = Element::new("a:r");
                run.push(properties);
                run.push(Element::new("a:t")).set_text(line);
                p.push(run);
                wrote = true;
            }
        }
        if !wrote {
            let mut end = template("a:endParaRPr");
            if let Some(piece) = paragraph.pieces.first() {
                piece.format.write(&mut end);
            }
            p.push(end);
        }
        body.push(p);
    }
}

/// Empties a text body but keeps the look of its first paragraph.
pub fn clear_text(body: &mut Element) {
    let empty = Paragraph {
        pieces: Vec::new(),
        format: ParagraphFormat::default(),
    };
    write_text(body, &[empty]);
}

/// Gives all of a text body the formatting of the first of `words`.
pub fn format_all(body: &mut Element, words: &[Paragraph]) {
    let Some(first) = words.first() else { return };
    let run = first.pieces.first().map(|p| p.format.clone());
    for p in body.elements_mut().filter(|e| e.is("p")) {
        if let Some(run) = &run
            && !run.is_empty()
        {
            format_paragraph(p, run);
        }
        first.format.write(p);
    }
}

/// The text body of a shape, added when it has none.
pub fn body_of(shape: &mut Element) -> Result<&mut Element, String> {
    match shape.local() {
        "sp" => {
            if shape.child("txBody").is_none() {
                let mut body = Element::new("p:txBody");
                body.push(Element::new("a:bodyPr").with(&[("anchor", "ctr")]));
                body.push(Element::new("a:lstStyle"));
                body.push(Element::new("a:p"))
                    .push(Element::new("a:pPr").with(&[("algn", "ctr")]));
                shape.insert_after(&["nvSpPr", "spPr", "style"], body);
            }
            shape
                .child_mut("txBody")
                .ok_or_else(|| "The shape has no text.".into())
        }
        "graphicFrame" => {
            Err("This is a table, chart, or diagram. Use set_table_cells or set_chart_data.".into())
        }
        "grpSp" => Err("This is a group. Use the id of a shape inside it.".into()),
        "pic" => Err("A picture cannot hold text. Add a text box instead.".into()),
        _ => Err("A line cannot hold text. Add a text box instead.".into()),
    }
}

/// Splits runs so that the characters `from..to` of a paragraph are in runs of their own, and visits
/// those runs.
pub fn visit_range(p: &mut Element, from: usize, to: usize, visit: &mut impl FnMut(&mut Element)) {
    let mut out = Vec::with_capacity(p.children.len() + 2);
    let mut at = 0;
    for node in std::mem::take(&mut p.children) {
        let Node::Element(mut run) = node else {
            out.push(node);
            continue;
        };
        if run.is("br") {
            at += 1;
            out.push(Node::Element(run));
            continue;
        }
        if !matches!(run.local(), "r" | "fld") {
            out.push(Node::Element(run));
            continue;
        }
        let text = run.child("t").map(Element::text).unwrap_or_default();
        let (start, end) = (at, at + text.len());
        at = end;
        let (a, b) = (from.clamp(start, end) - start, to.clamp(start, end) - start);
        if a >= b {
            out.push(Node::Element(run));
            continue;
        }
        // Fields hold one value and cannot be split.
        if run.is("fld") || (a == 0 && b == text.len()) {
            visit(&mut run);
            out.push(Node::Element(run));
            continue;
        }
        for (range, chosen) in [(0..a, false), (a..b, true), (b..text.len(), false)] {
            if range.is_empty() {
                continue;
            }
            let mut piece = run.clone();
            if let Some(t) = piece.child_mut("t") {
                t.set_text(&text[range]);
            }
            if chosen {
                visit(&mut piece);
            }
            out.push(Node::Element(piece));
        }
    }
    p.children = out;
}

pub fn format_paragraph(p: &mut Element, run: &RunFormat) {
    for e in p.elements_mut() {
        match e.local() {
            "r" | "fld" | "br" => run.write(e.ensure("a:rPr", &[])),
            "endParaRPr" => run.write(e),
            _ => {}
        }
    }
    if !run.is_empty() && p.child("r").is_none() && p.child("endParaRPr").is_none() {
        let mut end = Element::new("a:endParaRPr");
        run.write(&mut end);
        p.push(end);
    }
}

/// Finds every place `find` occurs, as byte ranges.
fn matches_of(text: &str, find: &str, match_case: bool) -> Vec<(usize, usize)> {
    if match_case {
        return text
            .match_indices(find)
            .map(|(at, found)| (at, at + found.len()))
            .collect();
    }
    let same = |a: char, b: char| a == b || a.to_lowercase().eq(b.to_lowercase());
    let mut out = Vec::new();
    let mut rest = 0;
    while let Some(start) = text[rest..]
        .char_indices()
        .map(|(i, _)| rest + i)
        .find(|at| {
            let mut own = text[*at..].chars();
            find.chars().all(|c| own.next().is_some_and(|o| same(o, c)))
        })
    {
        let length: usize = text[start..]
            .chars()
            .take(find.chars().count())
            .map(char::len_utf8)
            .sum();
        out.push((start, start + length));
        rest = start + length;
    }
    out
}

/// Replaces text inside a paragraph, keeping each match's own formatting.
fn replace_in(p: &mut Element, find: &str, with: &str, match_case: bool) -> usize {
    let found = matches_of(&paragraph_text(p), find, match_case);
    // From the end, so earlier positions stay valid.
    for (from, to) in found.iter().rev() {
        let mut first = true;
        visit_range(p, *from, *to, &mut |run| {
            if let Some(t) = run.child_mut("t") {
                t.set_text(if std::mem::take(&mut first) { with } else { "" });
            }
        });
        p.children.retain(|n| {
            !matches!(n, Node::Element(e)
                if e.is("r") && e.child("t").is_some_and(|t| t.text().is_empty()))
        });
    }
    found.len()
}

const BODY_CHILDREN_BEFORE_FIT: [&str; 1] = ["prstTxWarp"];

/// Text box settings: how text sits in its shape.
#[derive(Debug, Default)]
pub struct BoxFormat {
    anchor: Option<&'static str>,
    fit: Option<&'static str>,
    wrap: Option<bool>,
    margins: Option<[f32; 4]>,
    columns: Option<usize>,
}

impl BoxFormat {
    pub fn read(args: &Args<'_>) -> Result<Self, String> {
        let anchor = args.choice("vertical_align", &["top", "middle", "bottom"])?;
        let fit = args.choice("autofit", &["none", "shrink_text", "resize_shape"])?;
        let margins = match args.get("margins") {
            None => None,
            Some(value) => {
                let wrong = "'margins' must be one number, or [left, top, right, bottom].";
                let one = |v: &Value| v.as_f64().filter(|n| (0.0..=1000.0).contains(n));
                Some(match value {
                    Value::Array(list) if list.len() == 4 => {
                        let mut out = [0.0; 4];
                        for (slot, v) in out.iter_mut().zip(list) {
                            *slot = one(v).ok_or(wrong)? as f32;
                        }
                        out
                    }
                    v => [one(v).ok_or(wrong)? as f32; 4],
                })
            }
        };
        let columns = args.count("columns")?;
        if columns.is_some_and(|c| !(1..=16).contains(&c)) {
            return Err("'columns' must be between 1 and 16.".into());
        }
        Ok(Self {
            anchor: anchor.map(|a| match a {
                "middle" => "ctr",
                "bottom" => "b",
                _ => "t",
            }),
            fit: fit.map(|f| match f {
                "shrink_text" => "a:normAutofit",
                "resize_shape" => "a:spAutoFit",
                _ => "a:noAutofit",
            }),
            wrap: args.flag("wrap")?,
            margins,
            columns,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.anchor.is_none()
            && self.fit.is_none()
            && self.wrap.is_none()
            && self.margins.is_none()
            && self.columns.is_none()
    }

    pub fn write(&self, body: &mut Element) {
        if self.is_empty() {
            return;
        }
        let e = body.ensure("a:bodyPr", &[]);
        if let Some(anchor) = self.anchor {
            e.set("anchor", anchor);
        }
        if let Some(wrap) = self.wrap {
            e.set("wrap", if wrap { "square" } else { "none" });
        }
        if let Some(margins) = self.margins {
            for (name, value) in ["lIns", "tIns", "rIns", "bIns"].into_iter().zip(margins) {
                e.set(name, super::to_emu(value));
            }
        }
        if let Some(columns) = self.columns {
            e.set("numCol", columns.to_string());
            if columns > 1 && e.attr("spcCol").is_none() {
                e.set("spcCol", super::to_emu(18.0));
            }
        }
        if let Some(fit) = self.fit {
            e.remove_any(&["noAutofit", "normAutofit", "spAutoFit"]);
            e.insert_after(&BODY_CHILDREN_BEFORE_FIT, Element::new(fit));
        }
    }
}

impl Editor<'_> {
    /// Turns a link into what the file stores. An empty link removes one.
    pub(super) fn resolve_link(
        &mut self,
        part: &str,
        format: &mut RunFormat,
    ) -> Result<(), String> {
        let Some(link) = format.link.clone() else {
            return Ok(());
        };
        if link.is_empty() || link == "none" {
            format.resolved = Some(None);
            return Ok(());
        }
        let mut e = Element::new("a:hlinkClick");
        if let Some(target) = link.strip_prefix("slide:") {
            let (_, slide) = self.slide_at(&Value::from(target))?;
            e.set(
                "r:id",
                self.deck.package.relate(part, "slide", &slide.part)?,
            );
            e.set("action", "ppaction://hlinksldjump");
        } else {
            let scheme = link.split(':').next().unwrap_or_default().to_lowercase();
            if !link.contains(':')
                || !matches!(scheme.as_str(), "http" | "https" | "mailto" | "tel")
            {
                return Err(format!(
                    "'{link}' is not a link. Use https://…, mailto:…, or slide:3 for a slide in this deck."
                ));
            }
            e.set(
                "r:id",
                self.deck
                    .package
                    .relate_external(part, "hyperlink", &link)?,
            );
        }
        format.resolved = Some(Some(e));
        Ok(())
    }

    /// Reads `text` with the formatting next to it, ready to write into `part`.
    pub(super) fn read_words(
        &mut self,
        part: &str,
        value: &Value,
        args: &Args<'_>,
    ) -> Result<Vec<Paragraph>, String> {
        let mut text = read_text(value)?;
        with_defaults(
            &mut text,
            &RunFormat::read(args)?,
            &ParagraphFormat::read(args)?,
        );
        for paragraph in &mut text {
            for piece in &mut paragraph.pieces {
                self.resolve_link(part, &mut piece.format)?;
            }
        }
        Ok(text)
    }

    pub(super) fn set_text(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (part, id) = self.shape(args)?;
        let text = self.read_words(&part, args.need("text")?, args)?;
        let settings = BoxFormat::read(args)?;
        self.change(&part, &id, |shape| {
            let body = body_of(shape)?;
            write_text(body, &text);
            settings.write(body);
            Ok(())
        })?;
        self.refit.insert((part.clone(), id.clone()));
        Ok(json!({ "slide": self.slide_id(&part), "shape": id, "paragraphs": text.len() }))
    }

    pub(super) fn format_text(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (part, id) = self.shape(args)?;
        let mut run = RunFormat::read(args)?;
        let paragraph = ParagraphFormat::read(args)?;
        let settings = BoxFormat::read(args)?;
        if run.is_empty() && paragraph.is_empty() && settings.is_empty() {
            return Err("Say what to change, such as 'bold', 'size', 'color', or 'align'.".into());
        }
        self.resolve_link(&part, &mut run)?;
        let find = args.text("find")?.filter(|f| !f.is_empty());
        let only = args.list("paragraphs")?;
        let only: Option<Vec<usize>> = only
            .map(|list| {
                list.iter()
                    .map(|n| n.as_u64().map(|n| n as usize))
                    .collect::<Option<_>>()
                    .ok_or("'paragraphs' must be a list of numbers, counting from 1.")
            })
            .transpose()?;
        let changed = self.change(&part, &id, |shape| {
            let mut changed = 0;
            let mut format = |body: &mut Element| {
                settings.write(body);
                let paragraphs = body.elements_mut().filter(|e| e.is("p"));
                for (i, p) in paragraphs.enumerate() {
                    if only.as_ref().is_some_and(|only| !only.contains(&(i + 1))) {
                        continue;
                    }
                    if let Some(find) = find {
                        let found = matches_of(&paragraph_text(p), find, true);
                        for (from, to) in &found {
                            visit_range(p, *from, *to, &mut |r| run.write(r.ensure("a:rPr", &[])));
                        }
                        if found.is_empty() {
                            continue;
                        }
                    } else {
                        format_paragraph(p, &run);
                    }
                    paragraph.write(p);
                    changed += 1;
                }
            };
            // A table takes the formatting in every cell.
            if let Some(table) = shape.path_mut(&["graphic", "graphicData", "tbl"]) {
                table.walk_mut(&mut |e| {
                    if e.is("txBody") {
                        format(e);
                    }
                });
            } else {
                format(body_of(shape)?);
            }
            Ok(changed)
        })?;
        if changed == 0 && settings.is_empty() {
            return Err(match find {
                Some(find) => format!("The shape's text does not contain '{find}'."),
                None => "The shape has no such paragraph.".into(),
            });
        }
        self.refit.insert((part.clone(), id.clone()));
        Ok(json!({ "slide": self.slide_id(&part), "shape": id, "paragraphs": changed }))
    }

    pub(super) fn replace_text(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let find = args.need_text("find")?;
        let with = args.need_text("replace")?;
        if find.is_empty() {
            return Err("'find' cannot be empty.".into());
        }
        let match_case = args.flag("match_case")?.unwrap_or(true);
        let include_notes = args.flag("notes")?.unwrap_or(false);
        let whole_deck = ["slide", "slides", "all"]
            .iter()
            .all(|key| args.get(key).is_none());
        let slides = if whole_deck {
            self.deck.slides()?
        } else {
            self.slides(args)?
        };
        let mut total = 0;
        let mut places = Vec::new();
        for slide in slides {
            let mut parts = vec![slide.part.clone()];
            if include_notes {
                parts.extend(self.deck.package.related(&slide.part, "notesSlide"));
            }
            for part in parts {
                let doc = self.deck.package.xml(&part)?;
                let mut any = false;
                doc.root.walk(&mut |e| {
                    any |=
                        e.is("p") && !matches_of(&paragraph_text(e), find, match_case).is_empty();
                });
                if !any {
                    continue;
                }
                let shapes = shape_ids_with(&doc, find, match_case);
                let mut count = 0;
                self.root(&part)?.walk_mut(&mut |e| {
                    if e.is("p") {
                        count += replace_in(e, find, with, match_case);
                    }
                });
                total += count;
                if part == slide.part {
                    for id in shapes {
                        self.refit.insert((part.clone(), id));
                    }
                }
                places.push(json!({ "slide": slide.id, "count": count }));
            }
        }
        if total == 0 {
            return Err(format!(
                "'{find}' was not found. Text can be split over lines; check it with slides_read, or set match_case to false."
            ));
        }
        Ok(json!({ "count": total, "slides": places }))
    }
}

/// Shapes whose own text contains `find`.
fn shape_ids_with(doc: &XmlDoc, find: &str, match_case: bool) -> Vec<String> {
    let Some(tree) = shape_tree(doc) else {
        return Vec::new();
    };
    super::shape_paths(doc)
        .into_iter()
        .filter(|(_, path)| {
            super::at(tree, path)
                .and_then(|e| e.child("txBody"))
                .is_some_and(|body| {
                    body.named("p")
                        .any(|p| !matches_of(&paragraph_text(p), find, match_case).is_empty())
                })
        })
        .map(|(id, _)| id)
        .collect()
}
