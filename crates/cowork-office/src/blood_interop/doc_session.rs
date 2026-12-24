//! Fixtures for `blood/doc_session`: sessions of actions on open documents, and what the session is
//! like after each. See [`super`].
//!
//! All text is in the bundled Noto Sans, so that both sides have the same font. What is different
//! in Blood on purpose is kept out: text boxes, merged cells, and clicks into notes. With
//! `seed in 0..40` and 200 steps for each, both sides were the same too.

use std::fmt::Write as _;
use std::io::{Cursor, Write as _};
use std::sync::Arc;

use super::expect;
use crate::docs::edit::{Align, ListKind, TextFormat};
use crate::docs::session::{
    Clip, Match, Motion, PageRect, Session, Side, Spot, TableEdit, Toggle, save,
};
use crate::html;
use crate::render::{Color, Rect};

const AREA: &str = "doc_session";
const NAMESPACES: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
/// The parts whose paragraphs are compared, with the letter for each.
const PARTS: [(char, &str); 3] = [('m', ""), ('h', "header"), ('n', "footnotes")];
/// What `html N` pastes.
const PASTES: [&str; 3] = [
    "<p>Plain <b>bold</b> and <i>italic</i></p><p>Second</p>",
    "<h2>A heading</h2><ul><li>One</li><li>Two</li></ul><p>End</p>",
    "<table><tr><td>a</td><td>b</td></tr><tr><td>c</td><td>d</td></tr></table>",
];

fn n(value: f32) -> String {
    let short = (f64::from(value) * 100.0).round() / 100.0;
    format!("{:.2}", if short == 0.0 { 0.0 } else { short })
}

fn rect(r: Rect) -> String {
    [r.x, r.y, r.w, r.h].map(n).join(" ")
}

fn on_page(r: Option<PageRect>) -> String {
    r.map_or("none".into(), |r| format!("{} {}", r.page, rect(r.rect)))
}

fn hex(c: Option<Color>) -> String {
    c.map_or("-".into(), |c| format!("{:02x}{:02x}{:02x}", c.r, c.g, c.b))
}

fn quoted(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
}

fn unquoted(text: &str) -> String {
    text.replace("\\n", "\n").replace("\\t", "\t")
}

/// How many areas there are, the first, the last, and the average of all.
fn areas(all: &[Rect]) -> String {
    let (Some(first), Some(last)) = (all.first(), all.last()) else {
        return "0".into();
    };
    let mean = |of: fn(&Rect) -> f32| all.iter().map(of).sum::<f32>() / all.len() as f32;
    let mean = Rect::new(mean(|r| r.x), mean(|r| r.y), mean(|r| r.w), mean(|r| r.h));
    format!(
        "{} {} {} {}",
        all.len(),
        rect(*first),
        rect(*last),
        rect(mean)
    )
}

fn side(word: &str) -> Side {
    match word {
        "back" => Side::Back,
        "forward" => Side::Forward,
        _ => panic!("a side: {word}"),
    }
}

/// A session that takes actions as lines of text and writes what follows.
struct Play {
    s: Session,
    clip: Option<Clip>,
    found: Vec<Match>,
    out: String,
    /// The paragraphs, and the other lines that are only written when they change.
    texts: Vec<String>,
    kept: Vec<String>,
    /// Whether changes may be tracked. Columns of tables have another width in Blood when text in them is deleted.
    is_tracked: bool,
}

impl Play {
    fn new(file: &[u8]) -> Self {
        let mut s = Session::open(file, "Ada Editor").expect("a document");
        s.set_date("2026-01-02T03:04:05Z".into());
        let mut play = Self {
            s,
            clip: None,
            found: Vec::new(),
            out: String::new(),
            texts: Vec::new(),
            kept: vec![String::new(); 3],
            is_tracked: false,
        };
        play.state();
        play
    }

    /// Paragraphs go by where they are in their part, as their names are not the same everywhere.
    fn name(&self, id: &str) -> String {
        let editor = self.s.snapshot();
        let Ok(at) = editor.find(id) else {
            return "?".into();
        };
        for (letter, kind) in PARTS {
            if self.part(kind).as_deref() == Some(at.part.as_str()) {
                let xml = self.s.docx().xml(&at.part);
                let all = xml.descendants(xml.root());
                let before = all
                    .iter()
                    .take_while(|node| **node != at.node)
                    .filter(|node| xml.is(**node, "p"));
                return format!("{letter}{}", before.count());
            }
        }
        "other".into()
    }

    fn part(&self, kind: &str) -> Option<String> {
        match kind {
            "" => Some(self.s.docx().main.clone()),
            _ => self.s.docx().related(kind),
        }
    }

    fn all_texts(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (letter, kind) in PARTS {
            let Some(part) = self.part(kind) else {
                continue;
            };
            let docx = self.s.docx();
            let (xml, mut reader) = (docx.xml(&part), docx.reader(&part));
            for node in xml.descendants(xml.root()) {
                if xml.is(node, "p") {
                    out.push(format!("{letter}{}", quoted(&reader.one_para(node).text)));
                }
            }
        }
        out
    }

    fn changed(&mut self, which: usize, line: String) {
        if self.kept[which] != line {
            let _ = writeln!(self.out, "{line}");
            self.kept[which] = line;
        }
    }

    fn state(&mut self) {
        self.s.finish_pages();
        let spot = |s: &Self, spot: &Spot| format!("{} {}", s.name(&spot.block), spot.offset);
        let at = spot(self, self.s.focus());
        let _ = writeln!(self.out, "at {at} {}", on_page(self.s.caret()));
        if self.s.has_selection() {
            let from = spot(self, self.s.anchor());
            let start = on_page(self.s.selection_start());
            let _ = writeln!(self.out, "from {from} {start}");
            for page in 0..self.s.pages().len() {
                let on = self.s.selection_on(page);
                if !on.is_empty() {
                    let _ = writeln!(self.out, "on {page} {}", areas(&on));
                }
            }
            let _ = writeln!(self.out, "says {}", quoted(&self.s.selected_text()));
        }
        let l = self.s.look();
        let flags = [l.bold, l.italic, l.underline, l.strike].map(|b| if b { "1" } else { "0" });
        let align = l.align.map_or("-", Align::value);
        let list = match l.list {
            None => "-",
            Some(ListKind::Bullet) => "bullet",
            Some(ListKind::Number) => "number",
            Some(ListKind::None) => "none",
        };
        let look = format!(
            "look {} {} {} {} {} {align} {list} {} {}",
            flags.concat(),
            l.size.map_or("-".into(), n),
            hex(l.color),
            hex(l.highlight),
            l.link.unwrap_or("-".into()),
            l.font.unwrap_or("-".into()),
            l.style
        );
        self.changed(0, look);
        let table = self.s.table().map_or("table none".into(), |t| {
            format!(
                "table {} {} {} {} {}",
                t.row, t.column, t.span, t.rows, t.columns
            )
        });
        self.changed(1, table);
        let flags = format!(
            "is undo {} redo {} edited {} tracking {} shown {} changes {} comments {} pages {}",
            self.s.can_undo(),
            self.s.can_redo(),
            self.s.dirty(),
            self.s.tracking(),
            self.s.show_changes(),
            self.s.changes().len(),
            self.s.comments().len(),
            self.s.pages().len()
        );
        self.changed(2, flags);
        let now = self.all_texts();
        let old = std::mem::take(&mut self.texts);
        let same = |(a, b): &(&String, &String)| a == b;
        let start = now.iter().zip(&old).take_while(same).count();
        let most = now.len().min(old.len()) - start;
        let ends = now.iter().rev().zip(old.iter().rev());
        let end = ends.take(most).take_while(same).count();
        if start + end < now.len().max(old.len()) {
            // The app looks for matches again when the text changes.
            self.found.clear();
            let _ = writeln!(self.out, "text {start} {}", old.len() - start - end);
            for line in &now[start..now.len() - end] {
                let _ = writeln!(self.out, "+{line}");
            }
        }
        self.texts = now;
    }

    fn act(&mut self, action: &str) {
        let _ = writeln!(self.out, "> {action}");
        match self.run(action) {
            Ok(said) if said.is_empty() => {}
            Ok(said) => {
                let _ = writeln!(self.out, "= {said}");
            }
            Err(e) => {
                let _ = writeln!(self.out, "! {}", quoted(&e));
            }
        }
        self.state();
    }

    fn run(&mut self, action: &str) -> Result<String, String> {
        let (verb, rest) = action.split_once(' ').unwrap_or((action, ""));
        let args: Vec<&str> = rest.split(' ').collect();
        let number = |i: usize| args[i].parse::<usize>().expect("a number");
        let s = &mut self.s;
        let done = String::new();
        match verb {
            "insert" => s.insert(&unquoted(rest))?,
            "enter" => s.enter()?,
            "break" => s.line_break()?,
            "delete" => s.delete(side(args[0]), args[1] == "word")?,
            "deleteselection" => s.delete_selection()?,
            "tab" => s.tab(args[0] == "back")?,
            "bold" => s.toggle(Toggle::Bold)?,
            "italic" => s.toggle(Toggle::Italic)?,
            "underline" => s.toggle(Toggle::Underline)?,
            "strike" => s.toggle(Toggle::Strike)?,
            "size" => s.format_text(TextFormat {
                size: Some(number(0) as f32),
                ..TextFormat::default()
            })?,
            "color" => s.format_text(TextFormat {
                color: Some(rest.into()),
                ..TextFormat::default()
            })?,
            "highlight" => s.format_text(TextFormat {
                highlight: Some(rest.into()),
                ..TextFormat::default()
            })?,
            "link" => s.link(rest)?,
            "list" => s.toggle_list(match rest {
                "bullet" => ListKind::Bullet,
                _ => ListKind::Number,
            })?,
            "style" => s.set_style(rest)?,
            "align" => s.set_align(match rest {
                "left" => Align::Left,
                "center" => Align::Center,
                "right" => Align::Right,
                _ => Align::Justify,
            })?,
            "indent" => s.indent(rest == "more")?,
            "table" => s.insert_table(number(0), number(1))?,
            "pagebreak" => s.insert_page_break()?,
            "picture" => s.insert_picture("dot.png", Arc::from(picture()))?,
            "edit" => s.edit_table(match rest {
                "rowabove" => TableEdit::RowAbove,
                "rowbelow" => TableEdit::RowBelow,
                "columnleft" => TableEdit::ColumnLeft,
                "columnright" => TableEdit::ColumnRight,
                "deleterow" => TableEdit::DeleteRow,
                "deletecolumn" => TableEdit::DeleteColumn,
                _ => TableEdit::DeleteTable,
            })?,
            "go" => {
                let motion = match args[1] {
                    "character" => Motion::Character(side(args[2])),
                    "word" => Motion::Word(side(args[2])),
                    "line" => Motion::Line(side(args[2])),
                    "paragraph" => Motion::Paragraph(side(args[2])),
                    "document" => Motion::Document(side(args[2])),
                    "up" => Motion::Up,
                    _ => Motion::Down,
                };
                s.go(motion, args[0] == "extend");
            }
            "press" => {
                let point = |i: usize| args[i].parse::<f32>().expect("a number");
                s.press(
                    number(1),
                    point(2),
                    point(3),
                    number(4) as u32,
                    args[0] == "extend",
                );
            }
            "all" => s.select_all(),
            "undo" => return Ok(s.undo()?.to_string()),
            "redo" => return Ok(s.redo()?.to_string()),
            "copy" | "cut" => {
                let clip = if verb == "cut" { s.cut()? } else { s.copy() };
                let Some(clip) = clip else {
                    return Ok("nothing".into());
                };
                let said = quoted(clip.text());
                self.clip = Some(clip);
                return Ok(said);
            }
            "paste" => {
                let Some(clip) = &self.clip else {
                    return Ok("nothing".into());
                };
                return Ok(s.paste(clip)?.unwrap_or_default());
            }
            "html" => {
                let rich = html::read(PASTES[number(0)]);
                return Ok(s.paste_rich(&rich)?.unwrap_or_default());
            }
            "find" => {
                self.found = s.matches(rest);
                let next = s
                    .next_match(&self.found)
                    .map_or("-".into(), |i| i.to_string());
                let mut said = format!("{} next {next}", self.found.len());
                for page in 0..s.pages().len() {
                    let on: Vec<Rect> = s
                        .matches_on(page, &self.found)
                        .iter()
                        .map(|m| m.1)
                        .collect();
                    let _ = write!(said, " | {}", areas(&on));
                }
                return Ok(said);
            }
            "select" => {
                let Some(m) = self.found.get(number(0)) else {
                    return Ok("nothing".into());
                };
                s.select(m);
                return Ok(on_page(s.match_rects(m).first().copied()));
            }
            "replace" => {
                let with = unquoted(args[1]);
                let Some(m) = self.found.get(number(0)) else {
                    return Ok("nothing".into());
                };
                s.replace(m, &with)?;
            }
            "replaceall" => {
                let count = s.replace_all(args[0], &unquoted(args[1]))?;
                return Ok(count.to_string());
            }
            "comment" => s.comment(rest)?,
            "reply" | "resolve" | "uncomment" => {
                let all = s.comments();
                let Some(c) = all.get(number(0)) else {
                    return Ok("nothing".into());
                };
                match verb {
                    "reply" => s.reply(&c.id, args[1])?,
                    "resolve" => s.resolve(&c.id, args[1] == "yes")?,
                    _ => s.delete_comment(&c.id)?,
                }
            }
            "comments" => {
                let mut said = String::new();
                for page in 0..s.pages().len() {
                    let on: Vec<Rect> = s.comments_on(page).iter().map(|c| c.1).collect();
                    let _ = write!(said, " | {}", areas(&on));
                }
                for c in s.comments() {
                    let spot = on_page(s.comment_spot(&c.id));
                    let _ = write!(said, " / {} {} {spot}", c.author, quoted(&c.text));
                }
                return Ok(said.trim().into());
            }
            "tracking" => s.set_tracking(rest == "on")?,
            "show" => s.set_show_changes(rest == "on")?,
            "changes" => {
                let s = &self.s;
                let all = s.changes();
                let said = all.iter().map(|c| {
                    let spot = s.change_spot(c).map_or("-".into(), |m| {
                        format!("{} {} {}", self.name(&m.block), m.start, m.end)
                    });
                    format!("{} {spot} {}", c.kind, quoted(&c.text))
                });
                return Ok(said.collect::<Vec<_>>().join(" / "));
            }
            "settle" => {
                let ids = match args.get(1) {
                    None => Vec::new(),
                    Some(_) => match s.changes().get(number(1)) {
                        None => return Ok("nothing".into()),
                        Some(c) => vec![c.id.clone()],
                    },
                };
                s.settle_changes(args[0] == "accept", ids)?;
            }
            "saved" => s.mark_saved(s.revision()),
            "save" => {
                let bytes = save(s.snapshot())?;
                let again = Session::open(&bytes, "Ada Editor")?;
                let mut play = Self {
                    s: again,
                    clip: None,
                    found: Vec::new(),
                    out: String::new(),
                    texts: Vec::new(),
                    kept: Vec::new(),
                    is_tracked: false,
                };
                let texts = play.all_texts();
                play.s.finish_pages();
                let same = texts == self.all_texts();
                return Ok(format!("same {same} pages {}", play.s.pages().len()));
            }
            _ => panic!("an action: {action}"),
        }
        Ok(done)
    }
}

/// Numbers that look random and are always the same.
struct Dice(u32);

impl Dice {
    fn below(&mut self, most: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as usize % most
    }

    fn of<'a>(&mut self, all: &[&'a str]) -> &'a str {
        all[self.below(all.len())]
    }
}

const TEXTS: [&str; 9] = [
    "a",
    "b",
    " ",
    "stone ",
    "\u{e9}t\u{e9}",
    "cafe\u{301}",
    "two\\nlines",
    "x.y",
    "a longer piece of text ",
];
const QUERIES: [&str; 6] = ["stone", "a", "River", "of the", "paper", "zzz"];
const SIDES: [&str; 2] = ["back", "forward"];

/// A next action for a session as it is now.
fn next_action(play: &Play, dice: &mut Dice) -> String {
    let part = play.name(&play.s.focus().block).chars().next();
    let is_main = part == Some('m');
    let how = if dice.below(3) == 0 { "extend" } else { "move" };
    match dice.below(40) {
        0..=6 => format!("insert {}", dice.of(&TEXTS)),
        7 | 8 => "enter".into(),
        9 | 10 => format!("delete {} {}", dice.of(&SIDES), dice.of(&["char", "word"])),
        11..=16 => {
            let motion = match dice.below(10) {
                0..=3 if is_main => dice.of(&["up", "down"]).to_owned(),
                0..=4 => format!("character {}", dice.of(&SIDES)),
                5 | 6 => format!("word {}", dice.of(&SIDES)),
                7 => format!("line {}", dice.of(&SIDES)),
                9 if is_main => format!("document {}", dice.of(&SIDES)),
                _ => format!("paragraph {}", dice.of(&SIDES)),
            };
            format!("go {how} {motion}")
        }
        17..=21 => {
            let page = dice.below(play.s.pages().len());
            let (x, y) = (dice.below(612), dice.below(792));
            // Rust does not find the text of a note that the caret is in, so clicks stay out of them.
            let clicks = [1, 1, 1, 1, 2, 2, 3][dice.below(if y < 500 { 7 } else { 4 })];
            format!("press {how} {page} {x}.3 {y}.37 {clicks}")
        }
        22 => dice.of(&["bold", "italic", "underline"]).into(),
        23 => dice
            .of(&[
                "size 14",
                "color C00000",
                "color none",
                "highlight yellow",
                "link https://example.com/",
                "link none",
            ])
            .into(),
        24 => format!("list {}", dice.of(&["bullet", "number"])),
        25 => format!("style {}", dice.of(&["Head", "Normal", "Tight"])),
        26 => format!("align {}", dice.of(&["left", "center", "right", "justify"])),
        27 => format!("indent {}", dice.of(&["more", "less"])),
        28 => format!("tab {}", dice.of(&SIDES)),
        29 => match dice.below(6) {
            0 if is_main => "table 2 3".into(),
            1 if is_main => "pagebreak".into(),
            2 if is_main => "picture".into(),
            _ => "break".into(),
        },
        30 => {
            let all = [
                "rowabove",
                "rowbelow",
                "columnleft",
                "columnright",
                "deleterow",
                "deletecolumn",
                "deletetable",
            ];
            format!("edit {}", dice.of(&all))
        }
        31 | 32 => "undo".into(),
        33 => "redo".into(),
        34 => dice.of(&["copy", "cut"]).into(),
        35 | 36 => match dice.below(4) {
            0 => format!("html {}", dice.below(3)),
            _ => "paste".into(),
        },
        37 => match dice.below(4) {
            0 if is_main => "all".into(),
            1 => format!(
                "replaceall {} {}",
                dice.of(&["paper", "metal"]),
                dice.of(&["rock", "paper"])
            ),
            2 if !play.found.is_empty() => {
                format!("replace {} other", dice.below(play.found.len()))
            }
            _ => format!("find {}", dice.of(&QUERIES)),
        },
        38 => match dice.below(5) {
            0 => "comment Is this right?".into(),
            1 => format!("reply {} Yes.", dice.below(3)),
            2 => format!("resolve {} {}", dice.below(3), dice.of(&["yes", "no"])),
            3 => format!("uncomment {}", dice.below(3)),
            _ => "comments".into(),
        },
        _ => match dice.below(8) {
            0 if play.is_tracked => format!("tracking {}", dice.of(&["on", "off"])),
            1 => format!("show {}", dice.of(&["on", "off"])),
            2 => format!(
                "settle {} {}",
                dice.of(&["accept", "reject"]),
                dice.below(4)
            ),
            3 => format!("settle {}", dice.of(&["accept", "reject"])),
            4 => "saved".into(),
            5 => "save".into(),
            6 if !play.found.is_empty() => format!("select {}", dice.below(play.found.len())),
            _ => "changes".into(),
        },
    }
}

fn picture() -> Vec<u8> {
    let mut image = tiny_skia::Pixmap::new(6, 4).expect("a picture");
    image.fill(tiny_skia::Color::from_rgba8(200, 80, 20, 255));
    image.encode_png().expect("a picture")
}

fn run(text: &str) -> String {
    format!(r#"<w:r><w:t xml:space="preserve">{text}</w:t></w:r>"#)
}

fn looks(props: &str, text: &str) -> String {
    format!(r#"<w:r><w:rPr>{props}</w:rPr><w:t xml:space="preserve">{text}</w:t></w:r>"#)
}

fn para(props: &str, inner: &str) -> String {
    format!("<w:p><w:pPr>{props}</w:pPr>{inner}</w:p>")
}

fn table(rows: &[&[&str]]) -> String {
    let grid = r#"<w:gridCol w:w="2400"/>"#.repeat(rows[0].len());
    let mut out = format!(
        r#"<w:tbl><w:tblPr><w:tblStyle w:val="Lines"/></w:tblPr><w:tblGrid>{grid}</w:tblGrid>"#
    );
    for row in rows {
        let cells: String = row
            .iter()
            .map(|c| {
                let inner = if c.starts_with('<') {
                    (*c).to_owned()
                } else {
                    para("", &run(c))
                };
                format!(r#"<w:tc><w:tcPr><w:tcW w:w="2400" w:type="dxa"/></w:tcPr>{inner}</w:tc>"#)
            })
            .collect();
        let _ = write!(out, "<w:tr>{cells}</w:tr>");
    }
    out + "</w:tbl>"
}

fn words(count: usize, seed: u32) -> String {
    const WORDS: [&str; 12] = [
        "north",
        "a",
        "river",
        "stone,",
        "paper",
        "of the",
        "considerable",
        "metal.",
        "in",
        "following",
        "ocean",
        "to",
    ];
    let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9) | 1);
    let all: Vec<&str> = (0..count).map(|_| dice.of(&WORDS)).collect();
    all.join(" ")
}

const STYLES: &str = r#"<w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Noto Sans" w:hAnsi="Noto Sans" w:cs="Noto Sans" w:eastAsia="Noto Sans"/><w:sz w:val="20"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="120" w:line="264" w:lineRule="auto"/></w:pPr></w:pPrDefault></w:docDefaults><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style><w:style w:type="paragraph" w:styleId="Head"><w:name w:val="Head"/><w:next w:val="Normal"/><w:pPr><w:keepNext/><w:spacing w:before="240" w:after="60"/><w:outlineLvl w:val="0"/></w:pPr><w:rPr><w:b/><w:color w:val="1F497D"/><w:sz w:val="30"/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="Tight"><w:name w:val="Tight"/><w:pPr><w:contextualSpacing/><w:spacing w:before="100" w:after="100"/></w:pPr></w:style><w:style w:type="table" w:styleId="Lines"><w:name w:val="Lines"/><w:tblPr><w:tblBorders><w:top w:val="single" w:sz="8"/><w:insideH w:val="single" w:sz="4"/><w:insideV w:val="single" w:sz="4"/></w:tblBorders><w:tblCellMar><w:left w:w="100" w:type="dxa"/><w:right w:w="60" w:type="dxa"/></w:tblCellMar></w:tblPr></w:style>"#;
const NUMBERING: &str = r#"<w:abstractNum w:abstractNumId="1"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl><w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="lowerLetter"/><w:lvlText w:val="%2)"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="1440" w:hanging="360"/></w:pPr></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="1"/></w:num>"#;

/// A document with this body, a header and footnotes.
fn document(body: &str) -> Vec<u8> {
    let notes = [
        r#"<w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:footnote>"#.to_owned(),
        format!(r#"<w:footnote w:id="1">{}{}</w:footnote>"#, para("", &format!("<w:r><w:footnoteRef/></w:r>{}", run(" A short note of the stone."))), para("", &run(&words(30, 2)))),
        format!(r#"<w:footnote w:id="2">{}</w:footnote>"#, para("", &run(&words(12, 3)))),
    ]
    .concat();
    let header = para(
        r#"<w:jc w:val="right"/>"#,
        &format!(
            r#"{}<w:fldSimple w:instr=" PAGE "><w:r><w:t>9</w:t></w:r></w:fldSimple>"#,
            run("A header, page ")
        ),
    );
    let mut relations = String::new();
    let mut parts: Vec<(String, String)> = Vec::new();
    for (kind, tag, inner) in [
        ("styles", "styles", STYLES),
        ("numbering", "numbering", NUMBERING),
        ("header", "hdr", &header),
        ("footnotes", "footnotes", &notes),
    ] {
        let text = format!("<w:{tag} {NAMESPACES}>{inner}</w:{tag}>");
        parts.push((format!("word/{kind}.xml"), text));
        let _ = write!(
            relations,
            r#"<Relationship Id="{kind}" Type="{REL}/{kind}" Target="{kind}.xml"/>"#
        );
    }
    let list = |items: &str| {
        format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{items}</Relationships>"#
        )
    };
    let kinds: String = [("document", "document.main"), ("styles", "styles"), ("numbering", "numbering"), ("header", "header"), ("footnotes", "footnotes")]
        .map(|(name, kind)| format!(r#"<Override PartName="/word/{name}.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.{kind}+xml"/>"#))
        .concat();
    parts.push(("[Content_Types].xml".into(), format!(r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>{kinds}</Types>"#)));
    let main = format!(
        r#"<Relationship Id="rId1" Type="{REL}/officeDocument" Target="word/document.xml"/>"#
    );
    parts.push(("_rels/.rels".into(), list(&main)));
    parts.push(("word/_rels/document.xml.rels".into(), list(&relations)));
    let section = r#"<w:sectPr><w:headerReference w:type="default" r:id="header"/><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720"/></w:sectPr>"#;
    parts.push((
        "word/document.xml".into(),
        format!("<w:document {NAMESPACES}><w:body>{body}{section}</w:body></w:document>"),
    ));
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, text) in parts {
        zip.start_file(name.as_str(), options).expect("a part");
        zip.write_all(text.as_bytes()).expect("a part");
    }
    zip.finish().expect("a file").into_inner()
}

fn note(id: usize) -> String {
    format!(
        r#"<w:r><w:rPr><w:vertAlign w:val="superscript"/></w:rPr><w:footnoteReference w:id="{id}"/></w:r>"#
    )
}

const HEAD: &str = r#"<w:pStyle w:val="Head"/>"#;
const NUMBERED: &str = r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>"#;

/// Headings, lists, looks and a note.
fn text_body() -> String {
    [
        para(HEAD, &run("The river")),
        para(
            "",
            &[
                run("Some "),
                looks("<w:b/>", "bold"),
                run(" and "),
                looks(r#"<w:i/><w:color w:val="C00000"/>"#, "red italic"),
                run(" text of the stone, cafe\u{301} \u{e9}t\u{e9}"),
                note(1),
                run("."),
            ]
            .concat(),
        ),
        para("", &run(&words(70, 5))),
        para(NUMBERED, &run("First item")),
        para(NUMBERED, &run(&words(25, 6))),
        para(NUMBERED, ""),
        para(r#"<w:jc w:val="center"/>"#, &run("In the middle")),
        para("<w:bidi/>", &run("From the right, 12.")),
        para("", ""),
        para(
            r#"<w:jc w:val="both"/>"#,
            &format!("{}{}", run(&words(40, 7)), note(2)),
        ),
    ]
    .concat()
}

fn tables_body() -> String {
    let inner = format!(
        "{}{}",
        table(&[&["in", "side"], &["the", "cell"]]),
        para("", "")
    );
    [
        para("", &run("Before the table")),
        table(&[
            &["one", "two", &words(12, 8)],
            &["", &inner, "six"],
            &[
                "seven",
                &format!(
                    "{}{}",
                    para("", &run("eight")),
                    para(NUMBERED, &run("nine"))
                ),
                "ten",
            ],
        ]),
        para("", &run("Between, a stone")),
        table(&[&["a", "b"], &["c", "d"]]),
        para("", ""),
    ]
    .concat()
    // Blood keeps words whole in columns that are fitted to their text, and Rust breaks them.
    .replace("</w:tblPr>", r#"<w:tblLayout w:type="fixed"/></w:tblPr>"#)
}

/// Paragraphs that go over the ends of pages.
fn long_body() -> String {
    let mut out = String::new();
    for i in 0..14 {
        if i % 5 == 0 {
            out += &para(HEAD, &run(&format!("Part {i}")));
        }
        out += &para("", &run(&words(60 + i * 12, 20 + i as u32)));
    }
    out
}

fn tracked_body() -> String {
    let by = |id: usize| format!(r#"w:id="{id}" w:author="Bo" w:date="2025-01-01T00:00:00Z""#);
    let gone = |id: usize, text: &str| {
        format!(
            r#"<w:del {}><w:r><w:delText xml:space="preserve">{text}</w:delText></w:r></w:del>"#,
            by(id)
        )
    };
    let new = |id: usize, text: &str| format!("<w:ins {}>{}</w:ins>", by(id), run(text));
    [
        para(
            "",
            &[
                run("A stone "),
                gone(1, "was "),
                new(2, "is "),
                run("in the river."),
            ]
            .concat(),
        ),
        para(
            &format!("<w:rPr><w:ins {}/></w:rPr>", by(3)),
            &new(4, "A new paragraph"),
        ),
        para("", &run(&words(30, 9))),
        para("", &[gone(5, "Gone. "), run("Stays.")].concat()),
        table(&[&["a", "b"], &["c", "d"]]),
        para("", &run("The last paper")),
    ]
    .concat()
}

/// Actions that a random session finds too rarely.
const WALK: &str = "go move document back
go move down
go extend word forward
go extend word forward
copy
go move line forward
go move character forward
paste
undo
redo
press move 0 200.3 60.3 2
insert Top
press move 0 200.3 400.3 2
all
bold
go move document forward
insert The end
enter
enter
find stone
select 0
strike
highlight yellow
replace 0 rock
find the
save";

fn play(name: &str, body: &str, seed: u32, steps: usize) {
    let file = document(body);
    let mut play = Play::new(&file);
    play.is_tracked = matches!(name, "tracked" | "long");
    if seed == 0 {
        WALK.lines().for_each(|action| play.act(action));
    }
    let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9) | 1);
    for _ in 0..steps {
        let action = next_action(&play, &mut dice);
        play.act(&action);
    }
    play.act("save");
    if seed == 0 {
        expect(AREA, &format!("{name}.docx"), &file);
    }
    expect(AREA, &format!("{name}-{seed}.txt"), &play.out);
}

#[test]
fn sessions() {
    for (name, body) in [
        ("text", text_body()),
        ("tables", tables_body()),
        ("long", long_body()),
        ("tracked", tracked_body()),
    ] {
        for seed in 0..3 {
            play(name, &body, seed, 120);
        }
    }
    expect(AREA, "picture.png", picture());
}
