//! Paragraph layout: shaping, font fallback, line breaking, tabs, alignment, and right-to-left text.

use std::cell::OnceCell;
use std::ops::Range;
use std::sync::Arc;

use harfrust::{Buffer, Direction, Feature, ShapeOptions, ShaperFont, Tag};
use unicode_bidi::{BidiInfo, Level};
use unicode_linebreak::{BreakOpportunity, linebreaks};

use super::fonts::{Face, FontBook};
use super::{Color, Op, Rect, Stroke, symbols};

/// Stands for an inline object in run text. Give the run an [`InlineObject`] with its size.
pub const OBJECT_CHAR: char = '\u{FFFC}';

#[derive(Debug, Clone, PartialEq)]
pub struct TextStyle {
    pub family: String,
    /// Used for Chinese, Japanese, and Korean characters when set.
    pub east_asian_family: Option<String>,
    /// Points.
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub color: Color,
    pub underline: bool,
    pub strike: bool,
    pub highlight: Option<Color>,
    /// Points above the baseline. Negative lowers the text. Superscript callers also shrink `size`.
    pub baseline_shift: f32,
    /// Extra points after every character.
    pub letter_spacing: f32,
    /// Pair kerning. Word leaves it off unless the file asks for it.
    pub kerning: bool,
    pub link: Option<String>,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            family: "Arial".into(),
            east_asian_family: None,
            size: 11.0,
            bold: false,
            italic: false,
            color: Color::BLACK,
            underline: false,
            strike: false,
            highlight: None,
            baseline_shift: 0.0,
            letter_spacing: 0.0,
            kerning: true,
            link: None,
        }
    }
}

/// A picture or drawing that flows with the text. The caller draws it at the position reported in
/// [`Line::objects`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InlineObject {
    pub id: usize,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct TextRun {
    /// `\n` starts a new line in the same paragraph and `\t` moves to the next tab stop.
    pub text: String,
    pub style: TextStyle,
    pub object: Option<InlineObject>,
}

impl TextRun {
    pub fn new(text: impl Into<String>, style: TextStyle) -> Self {
        Self {
            text: text.into(),
            style,
            object: None,
        }
    }

    pub fn object(object: InlineObject, style: TextStyle) -> Self {
        Self {
            text: OBJECT_CHAR.into(),
            style,
            object: Some(object),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineHeight {
    /// A multiple of the font's own line height.
    Multiple(f32),
    Exact(f32),
    AtLeast(f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabAlign {
    Left,
    Center,
    Right,
    Decimal,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TabStop {
    /// Points from the left edge of the paragraph box.
    pub position: f32,
    pub align: TabAlign,
    /// Repeated to fill the gap, such as `.` in a table of contents.
    pub leader: Option<char>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParagraphOptions {
    /// Width of the box in points. `f32::INFINITY` turns wrapping off.
    pub width: f32,
    pub align: Align,
    /// Added to the left of every line.
    pub indent: f32,
    /// Added to the first line on top of `indent`. Negative for a hanging indent.
    pub first_line_indent: f32,
    pub indent_right: f32,
    pub line_height: LineHeight,
    /// Sorted by position.
    pub tabs: Vec<TabStop>,
    pub default_tab: f32,
    pub right_to_left: bool,
    /// Sets the height of an empty paragraph.
    pub empty_style: TextStyle,
}

impl Default for ParagraphOptions {
    fn default() -> Self {
        Self {
            width: f32::INFINITY,
            align: Align::Left,
            indent: 0.0,
            first_line_indent: 0.0,
            indent_right: 0.0,
            line_height: LineHeight::Multiple(1.0),
            tabs: Vec::new(),
            default_tab: 36.0,
            right_to_left: false,
            empty_style: TextStyle::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glyph {
    pub id: u32,
    /// Offset from the run's origin.
    pub x: f32,
    pub y: f32,
    pub advance: f32,
    /// Where the characters it draws start in the run's text, in bytes.
    pub text: u32,
}

/// Glyphs that share a face, size, and color. `x` and `y` place the start of the baseline.
#[derive(Debug, Clone)]
pub struct GlyphRun {
    pub face: Arc<Face>,
    pub size: f32,
    pub color: Color,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub glyphs: Vec<Glyph>,
    pub text: String,
}

#[derive(Debug, Clone)]
struct PlacedRun {
    glyphs: GlyphRun,
    style: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedObject {
    pub object: InlineObject,
    /// Relative to the paragraph's top left corner.
    pub rect: Rect,
}

/// A character, or a few that share a glyph, placed on a line. For carets and hit testing.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedCluster {
    /// Byte range in the joined run text.
    pub range: Range<usize>,
    pub x: f32,
    pub width: f32,
    pub right_to_left: bool,
}

/// One laid-out line. Positions are relative to the paragraph's top left corner.
#[derive(Debug, Clone)]
pub struct Line {
    /// Byte range in the joined run text.
    pub range: Range<usize>,
    pub top: f32,
    pub height: f32,
    pub baseline: f32,
    pub x: f32,
    /// Width without trailing spaces.
    pub width: f32,
    pub objects: Vec<PlacedObject>,
    /// In reading order.
    pub clusters: Vec<PlacedCluster>,
    runs: Vec<PlacedRun>,
}

#[derive(Debug, Clone)]
pub struct ParagraphLayout {
    pub lines: Vec<Line>,
    pub height: f32,
    /// The widest line, including its indent.
    pub width: f32,
    styles: Vec<TextStyle>,
}

impl ParagraphLayout {
    /// Appends the paragraph's drawing steps with its top left corner at `(x, y)`.
    pub fn draw(&self, x: f32, y: f32, out: &mut Vec<Op>) {
        self.draw_lines(0..self.lines.len(), x, y, out);
    }

    /// Draws some of the lines, for a paragraph split across pages or columns. The first line drawn
    /// starts at `y`.
    pub fn draw_lines(&self, lines: Range<usize>, x: f32, y: f32, out: &mut Vec<Op>) {
        let lines = &self.lines[lines];
        let y = y - lines.first().map_or(0.0, |l| l.top);
        for line in lines {
            for placed in &line.runs {
                if let Some(color) = self.styles[placed.style].highlight {
                    let area = Rect::new(
                        x + placed.glyphs.x,
                        y + line.top,
                        placed.glyphs.width,
                        line.height,
                    );
                    out.extend(Op::fill_rect(area, color));
                }
            }
            for placed in &line.runs {
                let style = &self.styles[placed.style];
                let mut run = placed.glyphs.clone();
                run.x += x;
                run.y += y;
                let (left, right, base) = (run.x, run.x + run.width, run.y);
                let thickness = (style.size / 18.0).max(0.4);
                let color = run.color;
                out.push(Op::Glyphs(run));
                let mut rule = |at: f32| {
                    out.extend(Op::line(
                        (left, at),
                        (right, at),
                        Stroke::solid(color, thickness),
                    ));
                };
                if style.underline {
                    rule(base + style.size * 0.12);
                }
                if style.strike {
                    rule(base - style.size * 0.27);
                }
                if let Some(url) = &style.link {
                    out.push(Op::Link {
                        rect: Rect::new(left, y + line.top, right - left, line.height),
                        url: url.clone(),
                    });
                }
            }
        }
    }
}

struct Item {
    style: usize,
    face: Arc<Face>,
    glyphs: Vec<Glyph>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Space,
    Tab,
    Object(usize),
}

/// The smallest unit that can move to another line.
struct Cluster {
    range: Range<usize>,
    advance: f32,
    item: usize,
    glyphs: Range<usize>,
    kind: Kind,
    level: Level,
    /// A line may start after this cluster.
    can_break: bool,
}

struct StyledText<'a> {
    text: String,
    runs: &'a [TextRun],
    /// End offset of each run in `text`.
    ends: Vec<usize>,
}

impl StyledText<'_> {
    fn run_at(&self, offset: usize) -> usize {
        self.ends
            .partition_point(|&end| end <= offset)
            .min(self.runs.len().saturating_sub(1))
    }
}

/// Lays out one paragraph.
pub fn layout_paragraph(
    book: &FontBook,
    runs: &[TextRun],
    options: &ParagraphOptions,
) -> ParagraphLayout {
    let mut joined = StyledText {
        text: String::new(),
        runs,
        ends: Vec::with_capacity(runs.len()),
    };
    for run in runs {
        for c in run.text.chars() {
            // Other separators would split the paragraph for the bidirectional algorithm.
            joined.text.push(match c {
                '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}' => '\n',
                '\u{1c}'..='\u{1e}' => ' ',
                c => c,
            });
        }
        joined.ends.push(joined.text.len());
    }
    let mut styles: Vec<TextStyle> = runs.iter().map(|r| r.style.clone()).collect();
    styles.push(options.empty_style.clone());

    let mut layout = ParagraphLayout {
        lines: Vec::new(),
        height: 0.0,
        width: 0.0,
        styles,
    };
    let mut start = 0;
    loop {
        let end = joined.text[start..]
            .find('\n')
            .map_or(joined.text.len(), |i| start + i);
        let last = end == joined.text.len();
        lay_out_segment(book, &joined, start..end, options, &mut layout);
        if last {
            break;
        }
        start = end + 1;
    }
    layout
}

/// The width of `text` on one line.
pub fn measure(book: &FontBook, text: &str, style: &TextStyle) -> f32 {
    let runs = [TextRun::new(text, style.clone())];
    layout_paragraph(book, &runs, &ParagraphOptions::default()).width
}

fn is_east_asian(c: char) -> bool {
    matches!(u32::from(c), 0x1100..=0x11ff | 0x2e80..=0x9fff | 0xa960..=0xa97f | 0xac00..=0xd7ff
        | 0xf900..=0xfaff | 0xfe30..=0xfe4f | 0xff00..=0xffef | 0x20000..=0x3ffff)
}

/// Marks and joiners stay with the face of the character before them.
fn joins_previous(c: char) -> bool {
    matches!(u32::from(c), 0x300..=0x36f | 0x200c | 0x200d | 0x20d0..=0x20ff | 0xfe00..=0xfe0f
        | 0x1f3fb..=0x1f3ff | 0xe0100..=0xe01ef)
}

/// The character to draw for one written in a symbol font: its private code when `face` is that
/// font, or the real character it stands for.
fn drawn_symbol(face: &Face, style: &TextStyle, c: char) -> char {
    if face.family.eq_ignore_ascii_case(style.family.trim())
        && let Some(private) = symbols::private(c)
        && face.has_char(private)
    {
        return private;
    }
    symbols::unicode(&style.family, c).unwrap_or(c)
}

fn shape_segment(
    book: &FontBook,
    joined: &StyledText<'_>,
    range: Range<usize>,
    rtl: bool,
) -> (Vec<Item>, Vec<Cluster>) {
    let text = &joined.text[range.clone()];
    let base = if rtl { Level::rtl() } else { Level::ltr() };
    let bidi = BidiInfo::new(text, Some(base));
    let mut breaks = vec![false; text.len() + 1];
    for (at, kind) in linebreaks(text) {
        breaks[at] = kind == BreakOpportunity::Allowed;
    }

    let mut items: Vec<Item> = Vec::new();
    let mut clusters: Vec<Cluster> = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((at, first)) = chars.next() {
        let run = joined.run_at(range.start + at);
        let style = &joined.runs[run].style;
        let level = bidi.levels[at];
        let family = |c: char| match &style.east_asian_family {
            Some(family) if is_east_asian(c) => family,
            _ => &style.family,
        };
        let symbols = symbols::is_symbol_family(&style.family);
        // Looking up a face for every character would take longer than shaping the text.
        let mains = [OnceCell::new(), OnceCell::new()];
        let main = |c: char| {
            let family = family(c);
            mains[usize::from(!std::ptr::eq(family, &style.family))]
                .get_or_init(|| book.face(family, style.bold, style.italic))
        };
        // The face of the style, when it can draw the character.
        let own = |c: char| {
            let main = main(c);
            let c = if symbols {
                drawn_symbol(main, style, c)
            } else {
                c
            };
            (main.has_char(c) || c.is_control() || c.is_whitespace()).then_some(main)
        };
        let other = |c: char| {
            let c = if symbols {
                drawn_symbol(main(c), style, c)
            } else {
                c
            };
            book.fallback(c, style.bold, style.italic)
                .unwrap_or_else(|| main(c).clone())
        };
        let face = own(first).map_or_else(|| other(first), Arc::clone);
        let special = match first {
            '\t' => Some(Kind::Tab),
            OBJECT_CHAR if joined.runs[run].object.is_some() => Some(Kind::Object(run)),
            _ => None,
        };
        if let Some(kind) = special {
            let end = at + first.len_utf8();
            let advance = match kind {
                Kind::Object(run) => joined.runs[run].object.map_or(0.0, |o| o.width),
                _ => 0.0,
            };
            clusters.push(Cluster {
                range: range.start + at..range.start + end,
                advance,
                item: items.len(),
                glyphs: 0..0,
                kind,
                level,
                can_break: breaks[end] || kind == Kind::Tab,
            });
            items.push(Item {
                style: run,
                face,
                glyphs: Vec::new(),
            });
            continue;
        }
        let mut end = at + first.len_utf8();
        while let Some(&(next, c)) = chars.peek() {
            let same = next < joined.ends[run] - range.start
                && bidi.levels[next] == level
                && c != '\t'
                && !(c == OBJECT_CHAR && joined.runs[run].object.is_some())
                && (joins_previous(c)
                    || own(c).map_or_else(|| other(c).id, |main| main.id) == face.id);
            if !same {
                break;
            }
            end = next + c.len_utf8();
            chars.next();
        }
        shape_item(
            &text[at..end],
            range.start + at,
            run,
            style,
            face,
            level,
            &breaks[at..=end],
            &mut items,
            &mut clusters,
        );
    }
    (items, clusters)
}

#[expect(
    clippy::too_many_arguments,
    reason = "one call site; the values are unrelated"
)]
fn shape_item(
    text: &str,
    offset: usize,
    run: usize,
    style: &TextStyle,
    face: Arc<Face>,
    level: Level,
    breaks: &[bool],
    items: &mut Vec<Item>,
    clusters: &mut Vec<Cluster>,
) {
    let mut buffer = Buffer::new();
    if symbols::is_symbol_family(&style.family) {
        for (at, c) in text.char_indices() {
            buffer.push(drawn_symbol(&face, style, c).into(), at as u32);
        }
    } else {
        buffer.push_str(text);
    }
    buffer.set_direction(if level.is_rtl() {
        Direction::RightToLeft
    } else {
        Direction::LeftToRight
    });
    buffer.guess_segment_properties();
    // Spaced text must not form ligatures, or the space inside them would be lost.
    let mut features = Vec::new();
    if style.letter_spacing != 0.0 {
        features.push(Feature::new(Tag::new(b"liga"), 0, ..));
    }
    if !style.kerning {
        features.push(Feature::new(Tag::new(b"kern"), 0, ..));
    }
    let shaper = ShaperFont::new(&face.font);
    let shaped = harfrust::shape(
        &shaper,
        &mut buffer,
        ShapeOptions::new().features(&features),
    )
    .is_ok();
    let scale = style.size / face.units_per_em();
    let x_scale = scale * face.x_scale;
    let has_bitmaps = face.has_bitmaps();
    let mut glyphs = Vec::new();
    // Glyph clusters as (byte offset, glyph range), in visual order.
    let mut groups: Vec<(usize, Range<usize>)> = Vec::new();
    if shaped {
        for (info, position) in buffer.glyph_infos().iter().zip(buffer.glyph_positions()) {
            let at = info.cluster as usize;
            match groups.last_mut() {
                Some((cluster, range)) if *cluster == at => range.end += 1,
                _ => groups.push((at, glyphs.len()..glyphs.len() + 1)),
            }
            let mut advance = position.x_advance as f32 * x_scale;
            if has_bitmaps
                && advance > 0.0
                && let Some(drawn) = face.bitmap_advance(info.glyph_id)
            {
                advance = advance.min(drawn * style.size);
            }
            glyphs.push(Glyph {
                id: info.glyph_id,
                x: position.x_offset as f32 * x_scale,
                y: -(position.y_offset as f32) * scale - style.baseline_shift,
                advance,
                text: 0,
            });
        }
    }
    groups.sort_by_key(|g| g.0);
    let item = items.len();
    for (i, (at, range)) in groups.iter().enumerate() {
        let end = groups.get(i + 1).map_or(text.len(), |g| g.0);
        let source = &text[*at..end];
        let advance: f32 = glyphs[range.clone()].iter().map(|g| g.advance).sum();
        let space = source.chars().all(|c| c.is_whitespace() && c != '\u{a0}');
        clusters.push(Cluster {
            range: offset + at..offset + end,
            advance: advance + style.letter_spacing,
            item,
            glyphs: range.clone(),
            kind: if space { Kind::Space } else { Kind::Text },
            level,
            can_break: breaks[end],
        });
    }
    items.push(Item {
        style: run,
        face,
        glyphs,
    });
}

/// The next tab stop after `x`.
fn next_tab(x: f32, options: &ParagraphOptions) -> TabStop {
    if let Some(stop) = options.tabs.iter().find(|t| t.position > x + 0.01) {
        return *stop;
    }
    let step = if options.default_tab > 1.0 {
        options.default_tab
    } else {
        36.0
    };
    // A hanging indent acts as a tab stop for the text after a list marker.
    let default = ((x + 0.01) / step).floor() * step + step;
    let position = if options.first_line_indent < 0.0 && x + 0.01 < options.indent {
        options.indent.min(default.max(options.indent))
    } else {
        default
    };
    TabStop {
        position,
        align: TabAlign::Left,
        leader: None,
    }
}

/// How far a tab at `x` moves, given the clusters after it.
fn tab_advance(
    x: f32,
    rest: &[Cluster],
    joined: &StyledText<'_>,
    options: &ParagraphOptions,
) -> (f32, Option<char>) {
    let stop = next_tab(x, options);
    let following = rest.iter().take_while(|c| c.kind != Kind::Tab);
    let shift = match stop.align {
        TabAlign::Left => 0.0,
        TabAlign::Center => following.map(|c| c.advance).sum::<f32>() / 2.0,
        TabAlign::Right => following.map(|c| c.advance).sum(),
        TabAlign::Decimal => following
            .take_while(|c| !joined.text[c.range.clone()].starts_with(['.', ',']))
            .map(|c| c.advance)
            .sum(),
    };
    ((stop.position - x - shift).max(0.0), stop.leader)
}

fn lay_out_segment(
    book: &FontBook,
    joined: &StyledText<'_>,
    range: Range<usize>,
    options: &ParagraphOptions,
    layout: &mut ParagraphLayout,
) {
    let (items, mut clusters) = if range.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        shape_segment(book, joined, range.clone(), options.right_to_left)
    };
    let mut start = 0;
    loop {
        let first_line = layout.lines.is_empty();
        let left = options.indent
            + if first_line {
                options.first_line_indent
            } else {
                0.0
            };
        let limit = options.width - options.indent_right;
        let mut x = left;
        let mut last_break = None;
        let mut end = start;
        while end < clusters.len() {
            if clusters[end].kind == Kind::Tab {
                clusters[end].advance = tab_advance(x, &clusters[end + 1..], joined, options).0;
            }
            let cluster = &clusters[end];
            // Trailing spaces hang past the edge instead of wrapping.
            if cluster.kind != Kind::Space && x + cluster.advance > limit + 0.01 && end > start {
                end = last_break.unwrap_or(end);
                break;
            }
            x += cluster.advance;
            end += 1;
            if cluster.can_break {
                last_break = Some(end);
            }
        }
        let finished = end >= clusters.len();
        place_line(
            book,
            joined,
            &items,
            &clusters[start..end],
            range.start,
            options,
            left,
            finished,
            layout,
        );
        start = end;
        if finished {
            break;
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "one call site; the values are unrelated"
)]
fn place_line(
    book: &FontBook,
    joined: &StyledText<'_>,
    items: &[Item],
    clusters: &[Cluster],
    segment_start: usize,
    options: &ParagraphOptions,
    left: f32,
    last_line: bool,
    layout: &mut ParagraphLayout,
) {
    let visible = clusters
        .iter()
        .rposition(|c| c.kind != Kind::Space)
        .map_or(0, |i| i + 1);
    let width: f32 = clusters[..visible].iter().map(|c| c.advance).sum();
    let limit = options.width - options.indent_right;
    let room = if limit.is_finite() {
        (limit - left - width).max(0.0)
    } else {
        0.0
    };
    let spaces = clusters[..visible]
        .iter()
        .filter(|c| c.kind == Kind::Space)
        .count();
    let has_tab = clusters.iter().any(|c| c.kind == Kind::Tab);
    let stretch = if options.align == Align::Justify && !last_line && spaces > 0 && !has_tab {
        room / spaces as f32
    } else {
        0.0
    };
    // Left and right swap for right-to-left paragraphs in both file formats' readers, so `align`
    // is always the visual side. Unstretched justified text hugs the reading edge.
    let offset = match options.align {
        Align::Center => room / 2.0,
        Align::Right => room,
        Align::Justify if stretch == 0.0 && options.right_to_left => room,
        Align::Left | Align::Justify => 0.0,
    };

    let mut ascent = 0.0f32;
    let mut descent = 0.0f32;
    let mut gap = 0.0f32;
    let mut grow = |face: &Face, style: &TextStyle| {
        let m = face.line_metrics();
        ascent = ascent.max(m.ascent * style.size + style.baseline_shift);
        descent = descent.max(m.descent * style.size - style.baseline_shift);
        gap = gap.max(m.line_gap * style.size);
    };
    let mut object_height = 0.0f32;
    for cluster in clusters {
        let item = &items[cluster.item];
        match cluster.kind {
            Kind::Object(run) => {
                let height = joined.runs[run].object.map_or(0.0, |o| o.height);
                object_height = object_height.max(height);
            }
            _ => grow(&item.face, &layout.styles[item.style]),
        }
    }
    if clusters.is_empty() {
        let style = joined
            .runs
            .get(joined.run_at(segment_start))
            .map_or(&options.empty_style, |r| &r.style);
        grow(&book.face(&style.family, style.bold, style.italic), style);
    }
    ascent = ascent.max(object_height);
    let natural = ascent + descent + gap;
    let (height, above) = match options.line_height {
        // Extra space goes above the text, which is where Word and PowerPoint put it.
        LineHeight::Multiple(m) => {
            let text = natural - object_height.min(ascent);
            let height = if object_height >= ascent && object_height > 0.0 {
                natural + text * (m - 1.0).max(0.0)
            } else {
                natural * m
            };
            (height, height - descent - gap)
        }
        LineHeight::Exact(h) => (h, h - descent - (h - ascent - descent).min(0.0) * 0.2),
        LineHeight::AtLeast(h) => (natural.max(h), natural.max(h) - descent - gap),
    };
    let top = layout.height;
    let baseline = top + above;

    // Reorder for display: reverse runs of clusters from the highest level down.
    let mut order: Vec<usize> = (0..clusters.len()).collect();
    let highest = clusters.iter().map(|c| c.level.number()).max().unwrap_or(0);
    let lowest_odd = clusters
        .iter()
        .map(|c| c.level.number())
        .filter(|l| l % 2 == 1)
        .min()
        .unwrap_or(highest + 1);
    for level in (lowest_odd..=highest).rev() {
        let mut i = 0;
        while i < order.len() {
            if clusters[order[i]].level.number() < level {
                i += 1;
                continue;
            }
            let from = i;
            while i < order.len() && clusters[order[i]].level.number() >= level {
                i += 1;
            }
            order[from..i].reverse();
        }
    }

    let mut x = left + offset;
    // Trailing spaces of a right-to-left line would otherwise push the text right.
    if options.right_to_left {
        x -= clusters[visible..].iter().map(|c| c.advance).sum::<f32>();
    }
    let mut runs: Vec<PlacedRun> = Vec::new();
    let mut objects = Vec::new();
    let mut open: Option<usize> = None;
    let mut placed: Vec<PlacedCluster> = clusters
        .iter()
        .map(|c| PlacedCluster {
            range: c.range.clone(),
            x: 0.0,
            width: c.advance,
            right_to_left: c.level.is_rtl(),
        })
        .collect();
    for index in order {
        let cluster = &clusters[index];
        placed[index].x = x;
        let item = &items[cluster.item];
        let style = &layout.styles[item.style];
        match cluster.kind {
            Kind::Object(run) => {
                if let Some(object) = joined.runs[run].object {
                    objects.push(PlacedObject {
                        object,
                        rect: Rect::new(x, baseline - object.height, object.width, object.height),
                    });
                }
                open = None;
            }
            Kind::Tab => {
                let (_, leader) = tab_advance(x - offset, &clusters[index + 1..], joined, options);
                if let Some(leader) = leader {
                    runs.extend(leader_run(
                        book,
                        leader,
                        item.style,
                        style,
                        x,
                        baseline,
                        cluster.advance,
                    ));
                } else if style.underline || style.highlight.is_some() {
                    runs.push(PlacedRun {
                        glyphs: empty_run(&item.face, style, x, baseline, cluster.advance),
                        style: item.style,
                    });
                }
                open = None;
            }
            Kind::Text | Kind::Space => {
                if index >= visible && cluster.kind == Kind::Space && !options.right_to_left {
                    x += cluster.advance;
                    continue;
                }
                if open != Some(cluster.item) {
                    runs.push(PlacedRun {
                        glyphs: empty_run(&item.face, style, x, baseline, 0.0),
                        style: item.style,
                    });
                    open = Some(cluster.item);
                }
                let extra = if cluster.kind == Kind::Space && index < visible {
                    stretch
                } else {
                    0.0
                };
                if let Some(run) = runs.last_mut() {
                    let mut pen = x - run.glyphs.x;
                    for glyph in &item.glyphs[cluster.glyphs.clone()] {
                        run.glyphs.glyphs.push(Glyph {
                            x: pen + glyph.x,
                            text: run.glyphs.text.len() as u32,
                            ..*glyph
                        });
                        pen += glyph.advance;
                    }
                    run.glyphs.width = x + cluster.advance + extra - run.glyphs.x;
                    let source = &joined.text[cluster.range.clone()];
                    if symbols::is_symbol_family(&style.family) {
                        let real = |c| symbols::unicode(&style.family, c).unwrap_or(c);
                        run.glyphs.text.extend(source.chars().map(real));
                    } else {
                        run.glyphs.text.push_str(source);
                    }
                }
                placed[index].width += extra;
                x += extra;
            }
        }
        x += cluster.advance;
    }
    let range = match (clusters.first(), clusters.last()) {
        (Some(first), Some(last)) => first.range.start..last.range.end,
        _ => segment_start..segment_start,
    };
    layout.width = layout.width.max(left + width);
    layout.height = top + height;
    layout.lines.push(Line {
        range,
        top,
        height,
        baseline,
        x: left + offset,
        width: width + stretch * spaces as f32,
        objects,
        clusters: placed,
        runs,
    });
}

fn empty_run(face: &Arc<Face>, style: &TextStyle, x: f32, y: f32, width: f32) -> GlyphRun {
    GlyphRun {
        face: face.clone(),
        size: style.size,
        color: style.color,
        x,
        y,
        width,
        glyphs: Vec::new(),
        text: String::new(),
    }
}

/// Fills a tab gap with a repeated character, aligned so stacked rows line up.
fn leader_run(
    book: &FontBook,
    leader: char,
    style_index: usize,
    style: &TextStyle,
    x: f32,
    baseline: f32,
    width: f32,
) -> Option<PlacedRun> {
    let face = book.face(&style.family, false, false);
    let id = face.font.charmap().map_unicode(leader)?;
    let step = style.size * if leader == '.' { 0.28 } else { 0.5 };
    let first = (x / step).ceil() * step;
    let mut run = empty_run(&face, style, x, baseline, width);
    let mut at = first;
    while at + step <= x + width {
        run.glyphs.push(Glyph {
            id: id.to_u32(),
            x: at - x,
            y: 0.0,
            advance: step,
            text: 0,
        });
        at += step;
    }
    Some(PlacedRun {
        glyphs: run,
        style: style_index,
    })
}
