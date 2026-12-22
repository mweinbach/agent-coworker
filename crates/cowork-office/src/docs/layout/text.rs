//! Paragraphs as styled runs, with the way back from laid-out text to document offsets.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use crate::render::Color;
use crate::render::fonts::FontBook;
use crate::render::text::{
    Align, InlineObject, LineHeight, ParagraphLayout, ParagraphOptions, TabStop, TextRun,
    TextStyle, layout_paragraph, measure,
};

use super::super::content::{COLUMN_BREAK, Label, PAGE_BREAK, Para, PieceKind};
use super::super::numbering::{Suffix, format_number};
use super::super::props::{Justify, LineRule, RunProps, VertAlign};

/// Paragraph layouts kept between edits.
const MAX_CACHED: usize = 20_000;
/// The inline object that reserves room for a list label.
const LABEL_OBJECT: usize = usize::MAX;

/// Laid-out paragraphs by content, so that an edit lays out only what changed.
#[derive(Debug, Default)]
pub struct Cache {
    layouts: HashMap<u64, (Arc<ParagraphLayout>, u32)>,
    round: u32,
}

impl Cache {
    /// Starts a new pass and forgets layouts the last two passes did not use.
    pub fn start_pass(&mut self) {
        self.round = self.round.wrapping_add(1);
        if self.layouts.len() > MAX_CACHED {
            let round = self.round;
            self.layouts.retain(|_, l| round.wrapping_sub(l.1) <= 2);
        }
    }

    pub fn paragraph(
        &mut self,
        book: &FontBook,
        runs: &[TextRun],
        options: &ParagraphOptions,
    ) -> Arc<ParagraphLayout> {
        let mut hasher = DefaultHasher::new();
        for run in runs {
            run.text.hash(&mut hasher);
            hash_style(&run.style, &mut hasher);
            if let Some(o) = run.object {
                (o.id, o.width.to_bits(), o.height.to_bits()).hash(&mut hasher);
            }
        }
        for value in [
            options.width,
            options.indent,
            options.first_line_indent,
            options.indent_right,
            options.default_tab,
        ] {
            value.to_bits().hash(&mut hasher);
        }
        let (kind, value) = match options.line_height {
            LineHeight::Multiple(v) => (0u8, v),
            LineHeight::Exact(v) => (1, v),
            LineHeight::AtLeast(v) => (2, v),
        };
        (
            kind,
            value.to_bits(),
            options.align as u8,
            options.right_to_left,
        )
            .hash(&mut hasher);
        for tab in &options.tabs {
            (tab.position.to_bits(), tab.align as u8, tab.leader).hash(&mut hasher);
        }
        hash_style(&options.empty_style, &mut hasher);
        let round = self.round;
        let entry = self
            .layouts
            .entry(hasher.finish())
            .or_insert_with(|| (Arc::new(layout_paragraph(book, runs, options)), round));
        entry.1 = round;
        entry.0.clone()
    }
}

fn hash_style(style: &TextStyle, hasher: &mut DefaultHasher) {
    (&style.family, &style.east_asian_family, &style.link).hash(hasher);
    (style.size.to_bits(), style.bold, style.italic, style.color).hash(hasher);
    (
        style.underline,
        style.strike,
        style.highlight,
        style.kerning,
    )
        .hash(hasher);
    (
        style.baseline_shift.to_bits(),
        style.letter_spacing.to_bits(),
    )
        .hash(hasher);
}

/// Values that depend on where the text is.
#[derive(Debug, Clone, Default)]
pub struct Context {
    /// The page number and page count to show, in headers and footers.
    pub page: Option<(String, String)>,
    /// The number of the note this text belongs to.
    pub note: Option<String>,
    /// The color behind the text, which decides what the automatic color is.
    pub background: Option<Color>,
    pub show_changes: bool,
}

/// A stretch of laid-out text and the document text it shows.
#[derive(Debug, Clone, Copy)]
struct Segment {
    shown: (usize, usize),
    source: (usize, usize),
}

#[derive(Debug, Clone, Default)]
pub struct OffsetMap(Vec<Segment>);

impl OffsetMap {
    /// The document offset for an offset in the laid-out text.
    pub fn source(&self, shown: usize) -> usize {
        let index = self.0.partition_point(|s| s.shown.1 <= shown);
        let Some(segment) = self.0.get(index) else {
            return self.0.last().map_or(0, |s| s.source.1);
        };
        let into = shown.saturating_sub(segment.shown.0);
        let (shown_len, source_len) = (
            segment.shown.1 - segment.shown.0,
            segment.source.1 - segment.source.0,
        );
        if shown_len == source_len {
            segment.source.0 + into
        } else if into >= shown_len {
            segment.source.1
        } else {
            segment.source.0
        }
    }
}

/// Runs ready for [`layout_paragraph`].
pub struct Shown {
    pub runs: Vec<TextRun>,
    pub map: OffsetMap,
    /// Offsets in the shown text just after a page or column break.
    pub breaks: Vec<(usize, char)>,
    /// Footnote references by offset in the shown text.
    pub notes: Vec<(usize, String)>,
    pub ends_with_break: bool,
}

/// Whether automatic text color must be white on this background.
fn is_dark(color: Color) -> bool {
    let c = |v: u8| u32::from(v);
    color.a > 127 && c(color.r) * 299 + c(color.g) * 587 + c(color.b) * 114 < 60 * 1000
}

pub fn style(props: &RunProps, background: Option<Color>) -> TextStyle {
    let complex = props.rtl == Some(true);
    let family = if complex {
        props.font_complex.as_ref().or(props.font.as_ref())
    } else {
        props.font.as_ref()
    };
    let size = if complex {
        props.size_complex.or(props.size)
    } else {
        props.size
    }
    .unwrap_or(10.0);
    let highlight = props.highlight.flatten().or(props.fill.flatten());
    let color = props.color.flatten().unwrap_or_else(|| {
        if highlight.or(background).is_some_and(is_dark) {
            Color::WHITE
        } else {
            Color::BLACK
        }
    });
    let (scale, shift) = match props.vert_align {
        Some(VertAlign::Super) => (0.65, size * 0.35),
        Some(VertAlign::Sub) => (0.65, size * -0.14),
        _ => (1.0, 0.0),
    };
    TextStyle {
        family: family.cloned().unwrap_or_else(|| "Times New Roman".into()),
        east_asian_family: props.font_east_asia.clone(),
        size: size * scale,
        bold: props.bold == Some(true),
        italic: props.italic == Some(true),
        color,
        underline: props.underline == Some(true),
        strike: props.strike == Some(true),
        highlight,
        baseline_shift: shift + props.position.unwrap_or(0.0),
        letter_spacing: props.spacing.unwrap_or(0.0),
        kerning: props.kern == Some(true),
        link: None,
    }
}

struct Builder {
    shown: Shown,
    /// Length of the shown text.
    at: usize,
}

impl Builder {
    fn add(&mut self, text: &str, style: TextStyle, source: (usize, usize)) {
        let start = self.at;
        self.at += text.len();
        self.shown.map.0.push(Segment {
            shown: (start, self.at),
            source,
        });
        if !text.is_empty() {
            self.shown.runs.push(TextRun::new(text, style));
        }
    }

    /// Adds text in capitals, keeping the offsets of characters that change length.
    fn add_caps(&mut self, text: &str, style: &TextStyle, small: bool, source: usize) {
        let mut at = source;
        for group in text
            .chars()
            .collect::<Vec<_>>()
            .chunk_by(|a, b| a.is_lowercase() == b.is_lowercase())
        {
            let lower = group[0].is_lowercase();
            let mut style = style.clone();
            if small && lower {
                style.size *= 0.8;
            }
            let plain: String = group.iter().collect();
            let upper: String = plain.to_uppercase();
            if upper.len() == plain.len() {
                self.add(&upper, style, (at, at + plain.len()));
                at += plain.len();
            } else {
                for c in group {
                    let upper: String = c.to_uppercase().collect();
                    self.add(&upper, style.clone(), (at, at + c.len_utf8()));
                    at += c.len_utf8();
                }
            }
        }
    }
}

/// The number a field shows on this page.
fn page_field(code: &str, context: &Context) -> Option<String> {
    let (page, total) = context.page.as_ref()?;
    let mut words = code.split_whitespace();
    let value = match words.next()?.to_ascii_uppercase().as_str() {
        "PAGE" => page,
        "NUMPAGES" | "SECTIONPAGES" => total,
        _ => return None,
    };
    let format = code.split("\\*").nth(1).map(str::trim);
    Some(match (format, value.parse::<i64>()) {
        (Some("ROMAN"), Ok(n)) => format_number(n, "upperRoman"),
        (Some("roman"), Ok(n)) => format_number(n, "lowerRoman"),
        _ => value.clone(),
    })
}

/// Turns a paragraph into runs. `note_numbers` gives footnotes and endnotes their marks.
pub fn show(
    para: &Para,
    context: &Context,
    note_numbers: &HashMap<(bool, String), String>,
) -> Shown {
    let mut b = Builder {
        shown: Shown {
            runs: Vec::new(),
            map: OffsetMap::default(),
            breaks: Vec::new(),
            notes: Vec::new(),
            ends_with_break: false,
        },
        at: 0,
    };
    let background = para.props.fill.flatten().or(context.background);
    let mut shown_field: Option<&str> = None;
    for (index, piece) in para.pieces.iter().enumerate() {
        let source = (piece.start, piece.end);
        let text = &para.text[piece.start..piece.end];
        let mut style = style(&piece.props, background);
        style.link = piece.link.as_ref().map(|l| l.to_string());
        if context.show_changes
            && let Some(change) = &piece.change
        {
            style.color = Color::rgb(192, 32, 32);
            if change.insertion {
                style.underline = true;
            } else {
                style.strike = true;
            }
        }
        // The stored result of a page number field is from another page.
        let field = piece.field.as_deref();
        if let Some(value) = field.and_then(|f| page_field(f, context)) {
            let repeat = shown_field == field;
            shown_field = field;
            b.add(if repeat { "" } else { &value }, style, source);
            continue;
        }
        shown_field = None;
        match &piece.kind {
            PieceKind::Text => {
                let small = piece.props.small_caps == Some(true);
                if small || piece.props.caps == Some(true) {
                    b.add_caps(text, &style, small, piece.start);
                } else {
                    b.add(text, style, source);
                }
            }
            PieceKind::Tab => b.add("\t", style, source),
            PieceKind::Break => {
                b.add("\n", style, source);
                let c = text.chars().next().unwrap_or('\n');
                b.shown.ends_with_break = false;
                if matches!(c, PAGE_BREAK | COLUMN_BREAK) {
                    b.shown.breaks.push((b.at, c));
                    b.shown.ends_with_break = true;
                }
                continue;
            }
            PieceKind::Object(object) if object.anchor.is_none() => {
                let start = b.at;
                b.shown.runs.push(TextRun::object(
                    InlineObject {
                        id: index,
                        width: object.width,
                        height: object.height,
                    },
                    style,
                ));
                b.at += 3;
                b.shown.map.0.push(Segment {
                    shown: (start, b.at),
                    source,
                });
            }
            PieceKind::Object(_) => {
                b.add("", style, source);
                continue;
            }
            PieceKind::Footnote(id) | PieceKind::Endnote(id) => {
                let footnote = matches!(piece.kind, PieceKind::Footnote(_));
                let mark = note_numbers
                    .get(&(footnote, id.clone()))
                    .map_or("*", String::as_str);
                if footnote {
                    b.shown.notes.push((b.at, id.clone()));
                }
                b.add(mark, style, source);
            }
            PieceKind::NoteMark => {
                b.add(context.note.as_deref().unwrap_or("*"), style, source);
            }
            PieceKind::Math(text) => {
                style.family = "Cambria Math".into();
                b.add(text, style, source);
            }
            PieceKind::Deleted(text) if context.show_changes => {
                let text: String = text
                    .chars()
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .collect();
                b.add(&text, style, source);
            }
            PieceKind::Deleted(_) | PieceKind::Field => continue,
        }
        b.shown.ends_with_break = false;
    }
    b.shown
}

/// Where a paragraph's text sits between the edges of its column.
#[derive(Debug, Clone, Copy)]
pub struct Indents {
    pub left: f32,
    pub right: f32,
    pub first: f32,
}

pub fn indents(para: &Para) -> Indents {
    let p = &para.props;
    let (start, end) = (p.left.unwrap_or(0.0), p.right.unwrap_or(0.0));
    let (left, right) = if p.bidi == Some(true) {
        (end, start)
    } else {
        (start, end)
    };
    Indents {
        left,
        right,
        first: p.first.unwrap_or(0.0),
    }
}

pub fn options(para: &Para, width: f32, default_tab: f32) -> ParagraphOptions {
    let p = &para.props;
    let rtl = p.bidi == Some(true);
    let indents = indents(para);
    let mut tabs: Vec<TabStop> = p
        .tabs
        .iter()
        .filter_map(|t| {
            Some(TabStop {
                position: t.position,
                align: t.align?,
                leader: t.leader,
            })
        })
        .collect();
    tabs.sort_by(|a, b| a.position.total_cmp(&b.position));
    ParagraphOptions {
        width: width.max(1.0),
        align: match p.justify.unwrap_or(Justify::Start) {
            Justify::Center => Align::Center,
            Justify::Both => Align::Justify,
            Justify::Start | Justify::Left if rtl => Align::Right,
            Justify::End | Justify::Right if !rtl => Align::Right,
            _ => Align::Left,
        },
        indent: indents.left,
        first_line_indent: indents.first,
        indent_right: indents.right,
        line_height: match p.line {
            Some((v, LineRule::Exact)) => LineHeight::Exact(v.max(1.0)),
            Some((v, LineRule::AtLeast)) => LineHeight::AtLeast(v),
            Some((v, LineRule::Multiple)) => LineHeight::Multiple(v.clamp(0.06, 132.0)),
            None => LineHeight::Multiple(1.0),
        },
        tabs,
        default_tab,
        right_to_left: rtl,
        empty_style: style(&para.mark, None),
    }
}

/// A list label laid out on its own, and where it starts.
#[derive(Debug, Clone)]
pub struct LaidLabel {
    pub layout: Arc<ParagraphLayout>,
    pub x: f32,
}

/// Lays out a list label and puts the space it takes at the front of `shown`.
pub fn add_label(
    book: &FontBook,
    cache: &mut Cache,
    label: &Label,
    options: &ParagraphOptions,
    background: Option<Color>,
    shown: &mut Shown,
) -> LaidLabel {
    let style = style(&label.run, background);
    let runs = [TextRun::new(label.text.clone(), style.clone())];
    let layout = cache.paragraph(book, &runs, &ParagraphOptions::default());
    let at = options.indent + options.first_line_indent;
    let width = layout.width;
    let x = match label.justify {
        Some(Justify::Right) => at - width,
        Some(Justify::Center) => at - width / 2.0,
        _ => at,
    };
    let end = x + width;
    let text = match label.suffix {
        Suffix::Nothing => end,
        Suffix::Space => end + measure(book, "\u{a0}", &style),
        Suffix::Tab => {
            let hanging = options.first_line_indent < 0.0 && end <= options.indent + 0.01;
            let stop = options.tabs.iter().map(|t| t.position).find(|p| *p > end);
            if hanging && stop.is_none_or(|s| s >= options.indent) {
                options.indent
            } else if let Some(stop) = stop {
                stop
            } else if end < options.indent {
                options.indent
            } else {
                let step = options.default_tab.max(1.0);
                ((end / step).floor() + 1.0) * step
            }
        }
    };
    let gap = InlineObject {
        id: LABEL_OBJECT,
        width: (text - at).max(0.0),
        height: 0.0,
    };
    shown.runs.insert(0, TextRun::object(gap, style));
    for segment in &mut shown.map.0 {
        segment.shown.0 += 3;
        segment.shown.1 += 3;
    }
    shown.map.0.insert(
        0,
        Segment {
            shown: (0, 3),
            source: (0, 0),
        },
    );
    for item in &mut shown.breaks {
        item.0 += 3;
    }
    for item in &mut shown.notes {
        item.0 += 3;
    }
    LaidLabel { layout, x }
}

/// The runs from a byte offset on, for laying out the rest of a paragraph at another width.
pub fn runs_from(runs: &[TextRun], offset: usize) -> Vec<TextRun> {
    let mut left = offset;
    let mut out = Vec::new();
    for run in runs {
        if left >= run.text.len() {
            left -= run.text.len();
            continue;
        }
        let mut run = run.clone();
        if left > 0 {
            run.text = run.text.get(left..).unwrap_or_default().to_owned();
            left = 0;
        }
        out.push(run);
    }
    out
}
