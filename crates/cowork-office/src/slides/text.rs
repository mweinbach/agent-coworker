//! Text bodies: inherited paragraph and character settings, bullets, columns, anchoring, and
//! vertical text.

use super::emu;
use super::paint::{Ctx, Paint};
use super::theme::percent;
use super::xml::Element;
use crate::render::text::{
    Align, LineHeight, ParagraphLayout, ParagraphOptions, TabAlign, TabStop, TextRun, TextStyle,
    layout_paragraph, measure,
};
use crate::render::{Color, Op, Rect, Transform};

const MAX_PARAGRAPHS: usize = 20_000;
/// PowerPoint measures "single" spacing in percentages of this multiple of the font size.
const LINE_FACTOR: f32 = 1.2;

#[derive(Debug, Clone, PartialEq)]
pub struct RunProps {
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub color: Option<Color>,
    pub latin: String,
    pub east_asian: String,
    pub complex: String,
    pub caps: Caps,
    /// Fraction of the size the text is raised.
    pub baseline: f32,
    pub spacing: f32,
    pub highlight: Option<Color>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caps {
    None,
    Small,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Spacing {
    Percent(f32),
    Points(f32),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Bullet {
    None,
    Char(String),
    Auto { kind: String, start: u32 },
    Picture,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParaProps {
    pub align: Align,
    pub rtl: bool,
    pub left: f32,
    pub right: f32,
    pub indent: f32,
    pub line: Spacing,
    pub before: Spacing,
    pub after: Spacing,
    pub bullet: Bullet,
    pub bullet_color: Option<Color>,
    /// A fraction of the text size, or points.
    pub bullet_size: Spacing,
    pub bullet_font: Option<String>,
    pub tabs: Vec<TabStop>,
    pub default_tab: f32,
    pub run: RunProps,
}

impl Default for ParaProps {
    fn default() -> Self {
        Self {
            align: Align::Left,
            rtl: false,
            left: 0.0,
            right: 0.0,
            indent: 0.0,
            line: Spacing::Percent(1.0),
            before: Spacing::Points(0.0),
            after: Spacing::Points(0.0),
            bullet: Bullet::None,
            bullet_color: None,
            bullet_size: Spacing::Percent(1.0),
            bullet_font: None,
            tabs: Vec::new(),
            default_tab: 72.0,
            run: RunProps {
                size: 18.0,
                bold: false,
                italic: false,
                underline: false,
                strike: false,
                color: None,
                latin: "+mn-lt".into(),
                east_asian: "+mn-ea".into(),
                complex: "+mn-cs".into(),
                caps: Caps::None,
                baseline: 0.0,
                spacing: 0.0,
                highlight: None,
            },
        }
    }
}

impl RunProps {
    pub fn apply(&mut self, ctx: &Ctx<'_>, e: &Element) {
        if let Some(size) = e.num("sz") {
            self.size = (size / 100.0).clamp(1.0, 4000.0);
        }
        if let Some(bold) = e.flag("b") {
            self.bold = bold;
        }
        if let Some(italic) = e.flag("i") {
            self.italic = italic;
        }
        if let Some(underline) = e.attr("u") {
            self.underline = underline != "none";
        }
        if let Some(strike) = e.attr("strike") {
            self.strike = strike != "noStrike";
        }
        match e.attr("cap") {
            Some("all") => self.caps = Caps::All,
            Some("small") => self.caps = Caps::Small,
            Some(_) => self.caps = Caps::None,
            None => {}
        }
        if let Some(baseline) = e.attr("baseline").and_then(percent) {
            self.baseline = baseline.clamp(-2.0, 2.0);
        }
        if let Some(spacing) = e.num("spc") {
            self.spacing = (spacing / 100.0).clamp(-400.0, 400.0);
        }
        for child in e.elements() {
            match child.local() {
                "latin" | "ea" | "cs" => {
                    if let Some(name) = child.attr("typeface").filter(|n| !n.is_empty()) {
                        let slot = match child.local() {
                            "latin" => &mut self.latin,
                            "ea" => &mut self.east_asian,
                            _ => &mut self.complex,
                        };
                        *slot = name.to_owned();
                    }
                }
                "highlight" => self.highlight = ctx.scheme.child_color(child, None),
                _ => {
                    if let Some(paint) = Paint::read(ctx, child, None) {
                        // Unfilled letters are outlines, which are drawn in the line's color.
                        self.color = paint
                            .color()
                            .or_else(|| Paint::child(ctx, e.child("ln")?, None)?.color());
                    }
                }
            }
        }
    }

    fn style(&self, ctx: &Ctx<'_>, scale: f32) -> TextStyle {
        let theme = &ctx.scheme.theme;
        let latin = theme.font(&self.latin);
        let east_asian = theme.font(&self.east_asian);
        let size = self.size * scale;
        TextStyle {
            family: if latin.is_empty() { "Arial" } else { latin }.to_owned(),
            east_asian_family: (!east_asian.is_empty()).then(|| east_asian.to_owned()),
            size: if self.baseline == 0.0 {
                size
            } else {
                size * 2.0 / 3.0
            },
            bold: self.bold,
            italic: self.italic,
            color: self
                .color
                .or_else(|| ctx.scheme.named("tx1"))
                .unwrap_or(Color::BLACK),
            underline: self.underline,
            strike: self.strike,
            highlight: self.highlight,
            baseline_shift: self.baseline * size,
            letter_spacing: self.spacing * scale,
            link: None,
        }
    }
}

fn spacing(e: &Element) -> Option<Spacing> {
    if let Some(p) = e.val("spcPct").and_then(percent) {
        return Some(Spacing::Percent(p.clamp(0.0, 20.0)));
    }
    let points = e.child("spcPts")?.num("val")? / 100.0;
    Some(Spacing::Points(points.clamp(0.0, 1584.0)))
}

impl ParaProps {
    /// Adds the settings of an `a:pPr` or `a:lvlNpPr` element.
    pub fn apply(&mut self, ctx: &Ctx<'_>, e: &Element) {
        match e.attr("algn") {
            Some("ctr") => self.align = Align::Center,
            Some("r") => self.align = Align::Right,
            Some("just" | "justLow" | "dist" | "thaiDist") => self.align = Align::Justify,
            Some(_) => self.align = Align::Left,
            None => {}
        }
        if let Some(rtl) = e.flag("rtl") {
            self.rtl = rtl;
        }
        let length = |name| e.attr(name).map(emu);
        if let Some(left) = length("marL") {
            self.left = left;
        }
        if let Some(right) = length("marR") {
            self.right = right;
        }
        if let Some(indent) = length("indent") {
            self.indent = indent;
        }
        if let Some(tab) = length("defTabSz").filter(|t| *t > 1.0) {
            self.default_tab = tab;
        }
        for child in e.elements() {
            match child.local() {
                "lnSpc" => self.line = spacing(child).unwrap_or(self.line),
                "spcBef" => self.before = spacing(child).unwrap_or(self.before),
                "spcAft" => self.after = spacing(child).unwrap_or(self.after),
                "buNone" => self.bullet = Bullet::None,
                "buChar" => {
                    self.bullet = Bullet::Char(child.attr("char").unwrap_or("•").to_owned());
                }
                "buAutoNum" => {
                    self.bullet = Bullet::Auto {
                        kind: child.attr("type").unwrap_or("arabicPeriod").to_owned(),
                        start: child
                            .attr("startAt")
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(1),
                    };
                }
                "buBlip" => self.bullet = Bullet::Picture,
                "buClr" => self.bullet_color = ctx.scheme.child_color(child, None),
                "buClrTx" => self.bullet_color = None,
                "buSzPct" => {
                    let size = child.attr("val").and_then(percent).unwrap_or(1.0);
                    self.bullet_size = Spacing::Percent(size.clamp(0.25, 4.0));
                }
                "buSzPts" => {
                    self.bullet_size = Spacing::Points(child.num("val").unwrap_or(1800.0) / 100.0);
                }
                "buSzTx" => self.bullet_size = Spacing::Percent(1.0),
                "buFont" => self.bullet_font = child.attr("typeface").map(str::to_owned),
                "buFontTx" => self.bullet_font = None,
                "tabLst" => {
                    self.tabs = child
                        .named("tab")
                        .take(64)
                        .filter_map(|t| {
                            Some(TabStop {
                                position: emu(t.attr("pos")?),
                                align: match t.attr("algn") {
                                    Some("ctr") => TabAlign::Center,
                                    Some("r") => TabAlign::Right,
                                    Some("dec") => TabAlign::Decimal,
                                    _ => TabAlign::Left,
                                },
                                leader: None,
                            })
                        })
                        .collect();
                    self.tabs.sort_by(|a, b| a.position.total_cmp(&b.position));
                }
                _ => {}
            }
        }
        if !e.is("pPr")
            && let Some(run) = e.child("defRPr")
        {
            self.run.apply(ctx, run);
        }
    }
}

/// Settings for each of the nine outline levels.
#[derive(Debug, Clone, Default)]
pub struct Levels(pub [ParaProps; 9]);

impl Levels {
    /// Adds a list style such as `a:lstStyle` or `p:titleStyle`.
    pub fn apply(&mut self, ctx: &Ctx<'_>, list: &Element) {
        if let Some(all) = list.child("defPPr") {
            for level in &mut self.0 {
                level.apply(ctx, all);
            }
        }
        for (i, level) in self.0.iter_mut().enumerate() {
            if let Some(e) = list.child(&format!("lvl{}pPr", i + 1)) {
                level.apply(ctx, e);
            }
        }
    }

    pub fn each_run(&mut self, edit: impl Fn(&mut RunProps)) {
        for level in &mut self.0 {
            edit(&mut level.run);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Anchor {
    Top,
    Middle,
    Bottom,
}

/// Settings of the text box itself.
#[derive(Debug, Clone)]
pub struct BodyProps {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub anchor: Anchor,
    pub anchor_center: bool,
    pub wrap: bool,
    pub vertical: String,
    pub rotation: f32,
    pub upright: bool,
    pub columns: usize,
    pub column_gap: f32,
    pub font_scale: f32,
    pub line_reduction: f32,
    pub fit: Fit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    None,
    /// Text shrinks to the shape.
    Text,
    /// The shape grows with the text.
    Shape,
}

impl Default for BodyProps {
    fn default() -> Self {
        Self {
            left: 7.2,
            top: 3.6,
            right: 7.2,
            bottom: 3.6,
            anchor: Anchor::Top,
            anchor_center: false,
            wrap: true,
            vertical: "horz".into(),
            rotation: 0.0,
            upright: false,
            columns: 1,
            column_gap: 0.0,
            font_scale: 1.0,
            line_reduction: 0.0,
            fit: Fit::None,
        }
    }
}

impl BodyProps {
    pub fn apply(&mut self, e: &Element) {
        let set = |name: &str, slot: &mut f32| {
            if let Some(v) = e.attr(name) {
                *slot = emu(v);
            }
        };
        set("lIns", &mut self.left);
        set("tIns", &mut self.top);
        set("rIns", &mut self.right);
        set("bIns", &mut self.bottom);
        set("spcCol", &mut self.column_gap);
        match e.attr("anchor") {
            Some("ctr") => self.anchor = Anchor::Middle,
            Some("b") => self.anchor = Anchor::Bottom,
            Some(_) => self.anchor = Anchor::Top,
            None => {}
        }
        if let Some(center) = e.flag("anchorCtr") {
            self.anchor_center = center;
        }
        if let Some(wrap) = e.attr("wrap") {
            self.wrap = wrap != "none";
        }
        if let Some(vertical) = e.attr("vert") {
            self.vertical = vertical.to_owned();
        }
        if let Some(rotation) = e.num("rot") {
            self.rotation = rotation / 60_000.0;
        }
        if let Some(upright) = e.flag("upright") {
            self.upright = upright;
        }
        if let Some(columns) = e.num("numCol") {
            self.columns = columns.clamp(1.0, 16.0) as usize;
        }
        for child in e.elements() {
            match child.local() {
                "noAutofit" => {
                    self.fit = Fit::None;
                    self.font_scale = 1.0;
                    self.line_reduction = 0.0;
                }
                "spAutoFit" => {
                    self.fit = Fit::Shape;
                    self.font_scale = 1.0;
                    self.line_reduction = 0.0;
                }
                "normAutofit" => {
                    self.fit = Fit::Text;
                    let get = |name| child.attr(name).and_then(percent);
                    self.font_scale = get("fontScale").unwrap_or(1.0).clamp(0.05, 1.0);
                    self.line_reduction = get("lnSpcReduction").unwrap_or(0.0).clamp(0.0, 0.8);
                }
                _ => {}
            }
        }
    }

    /// 0 for horizontal text, otherwise the angle the text is turned by.
    fn turn(&self) -> f32 {
        match self.vertical.as_str() {
            "vert" | "eaVert" | "mongolianVert" => 90.0,
            "vert270" => 270.0,
            _ => 0.0,
        }
    }
}

/// Values that only drawing knows, such as the slide's own number.
#[derive(Debug, Clone, Default)]
pub struct Fields {
    pub slide_number: Option<usize>,
}

struct Block {
    layout: ParagraphLayout,
    before: f32,
    after: f32,
    bullet: Option<(ParagraphLayout, f32)>,
}

/// Laid-out text, ready to draw.
pub struct TextLayout {
    pub ops: Vec<Op>,
    /// Height of all lines, and the room there was for them.
    pub height: f32,
    pub room: f32,
    /// The widest line, and the room there was for it.
    pub width: f32,
    pub width_room: f32,
    pub lines: usize,
    pub is_empty: bool,
}

/// The settings for paragraph `p`.
pub fn paragraph_props(ctx: &Ctx<'_>, levels: &Levels, p: &Element) -> ParaProps {
    let own = p.child("pPr");
    let level = own
        .and_then(|e| e.num("lvl"))
        .map_or(0, |l| l.clamp(0.0, 8.0) as usize);
    let mut props = levels.0[level].clone();
    if let Some(own) = own {
        props.apply(ctx, own);
    }
    props
}

/// Lays out a text body in `area`, both in the shape's coordinates.
pub fn layout_body(
    ctx: &Ctx<'_>,
    body: &Element,
    levels: &Levels,
    props: &BodyProps,
    area: Rect,
    fields: &Fields,
) -> TextLayout {
    let turn = props.turn();
    let stacked = props.vertical.starts_with("wordArtVert");
    let (w, h) = if turn == 0.0 {
        (area.w, area.h)
    } else {
        (area.h, area.w)
    };
    // Insets are named for the page, so they move when the text turns.
    let (left, top, right, bottom) = match turn as i32 {
        90 => (props.top, props.right, props.bottom, props.left),
        270 => (props.bottom, props.left, props.top, props.right),
        _ => (props.left, props.top, props.right, props.bottom),
    };
    let inner_w = (w - left - right).max(1.0);
    let inner_h = (h - top - bottom).max(0.0);
    let gap = props.column_gap.min(inner_w / props.columns as f32);
    let column = ((inner_w - gap * (props.columns - 1) as f32) / props.columns as f32).max(1.0);
    let width = if props.wrap { column } else { f32::INFINITY };

    let mut blocks = lay_out_paragraphs(ctx, body, levels, props, width, fields, stacked);
    let mut widest = blocks.iter().map(|b| b.layout.width).fold(0.0, f32::max);
    let mut shift = 0.0;
    let centered = props.anchor_center && props.columns == 1;
    if !props.wrap || centered {
        // Lay out again at the natural width so alignment has something to align to.
        blocks = lay_out_paragraphs(ctx, body, levels, props, widest + 0.1, fields, stacked);
        let first = body.named("p").next();
        let align = first.map_or(Align::Left, |p| paragraph_props(ctx, levels, p).align);
        shift = match align {
            _ if centered => (inner_w - widest) / 2.0,
            Align::Center => (inner_w - widest) / 2.0,
            Align::Right => inner_w - widest,
            _ => 0.0,
        };
    }
    let is_empty = blocks
        .iter()
        .all(|b| b.layout.lines.iter().all(|l| l.range.is_empty()));
    let line_count = blocks.iter().map(|b| b.layout.lines.len()).sum();

    // Split into columns. A column takes at least one line.
    let mut columns: Vec<Vec<(usize, std::ops::Range<usize>, f32)>> = vec![Vec::new()];
    let mut y = 0.0f32;
    let mut tallest = 0.0f32;
    for (i, block) in blocks.iter().enumerate() {
        let mut from = 0;
        if y > 0.0 {
            y += block.before;
        }
        let mut start_y = y;
        for (n, line) in block.layout.lines.iter().enumerate() {
            let full = props.columns > 1
                && columns.len() < props.columns
                && y + line.height > inner_h + 0.5
                && y > 0.0;
            if full {
                if let Some(current) = columns.last_mut() {
                    current.push((i, from..n, start_y));
                }
                columns.push(Vec::new());
                (from, y, start_y) = (n, 0.0, 0.0);
            }
            y += line.height;
            tallest = tallest.max(y);
        }
        if let Some(current) = columns.last_mut() {
            current.push((i, from..block.layout.lines.len(), start_y));
        }
        y += block.after;
    }
    widest = widest.min(if props.wrap { column } else { widest });
    let height = tallest;
    let offset_y = top
        + match props.anchor {
            Anchor::Top => 0.0,
            Anchor::Middle => (inner_h - height) / 2.0,
            Anchor::Bottom => inner_h - height,
        };
    let mut ops = Vec::new();
    for (c, parts) in columns.into_iter().enumerate() {
        let x = left + shift + c as f32 * (column + gap);
        for (i, lines, at) in parts {
            let block = &blocks[i];
            if lines.start == 0
                && let Some((bullet, offset)) = &block.bullet
                && let (Some(first), Some(mark)) =
                    (block.layout.lines.first(), bullet.lines.first())
            {
                let y = offset_y + at + first.baseline - mark.baseline;
                bullet.draw(x + offset, y, &mut ops);
            }
            block.layout.draw_lines(lines, x, offset_y + at, &mut ops);
        }
    }
    let transform = match turn as i32 {
        90 => Transform::from_row(0.0, 1.0, -1.0, 0.0, area.x + area.w, area.y),
        270 => Transform::from_row(0.0, -1.0, 1.0, 0.0, area.x, area.y + area.h),
        _ => Transform::from_translate(area.x, area.y),
    };
    TextLayout {
        ops: if ops.is_empty() {
            ops
        } else {
            vec![Op::Group {
                transform,
                clip: None,
                opacity: 1.0,
                ops,
            }]
        },
        height,
        room: inner_h,
        width: widest,
        width_room: inner_w,
        lines: line_count,
        is_empty,
    }
}

fn lay_out_paragraphs(
    ctx: &Ctx<'_>,
    body: &Element,
    levels: &Levels,
    props: &BodyProps,
    width: f32,
    fields: &Fields,
    stacked: bool,
) -> Vec<Block> {
    let mut counters: [Option<(String, u32)>; 9] = Default::default();
    let mut out = Vec::new();
    for p in body.named("p").take(MAX_PARAGRAPHS) {
        let para = paragraph_props(ctx, levels, p);
        let level = p
            .child("pPr")
            .and_then(|e| e.num("lvl"))
            .map_or(0, |l| l.clamp(0.0, 8.0) as usize);
        let mut runs = Vec::new();
        for e in p.elements() {
            add_runs(ctx, e, &para.run, props.font_scale, fields, &mut runs);
        }
        if stacked {
            for run in &mut runs {
                run.text = run.text.chars().flat_map(|c| [c, '\n']).collect();
            }
            if let Some(last) = runs.last_mut() {
                last.text.pop();
            }
        }
        let mut end = para.run.clone();
        if let Some(e) = p.child("endParaRPr") {
            end.apply(ctx, e);
        }
        let has_text = runs.iter().any(|r| !r.text.is_empty());
        let first_style = runs
            .first()
            .map_or_else(|| end.style(ctx, props.font_scale), |r| r.style.clone());

        let mut bullet = None;
        let mut first_indent = para.indent;
        // An empty paragraph shows no bullet and does not count.
        if has_text {
            for deeper in counters.iter_mut().skip(level + 1) {
                *deeper = None;
            }
            let marker = match &para.bullet {
                Bullet::None => {
                    counters[level] = None;
                    None
                }
                Bullet::Char(c) => {
                    counters[level] = None;
                    Some(symbol_text(c, para.bullet_font.as_deref()))
                }
                Bullet::Picture => {
                    counters[level] = None;
                    ctx.note("Picture bullets are drawn as dots.");
                    Some(("•".to_owned(), false))
                }
                Bullet::Auto { kind, start } => {
                    let next = match &counters[level] {
                        Some((before, n)) if before == kind => n.saturating_add(1),
                        _ => *start,
                    };
                    counters[level] = Some((kind.clone(), next));
                    Some((number_text(kind, next), true))
                }
            };
            if let Some((text, own_font)) = marker {
                let mut style = first_style.clone();
                let base = runs
                    .first()
                    .map_or(para.run.size * props.font_scale, |r| r.style.size);
                style.size = match para.bullet_size {
                    Spacing::Percent(p) => base * p,
                    Spacing::Points(p) => p * props.font_scale,
                }
                .clamp(1.0, 4000.0);
                style.underline = false;
                style.strike = false;
                style.link = None;
                style.highlight = None;
                style.baseline_shift = 0.0;
                if let Some(color) = para.bullet_color {
                    style.color = color;
                }
                if own_font {
                    if let Some(font) = &para.bullet_font {
                        style.family = ctx.scheme.theme.font(font).to_owned();
                    }
                } else {
                    style.family = "Arial".into();
                    style.bold = false;
                    style.italic = false;
                }
                let mark_width = measure(ctx.book, &text, &style);
                let room = (-para.indent).max(0.0);
                let at = para.left + para.indent;
                first_indent = if mark_width <= room {
                    0.0
                } else {
                    // A wide marker pushes the text to the next tab stop.
                    let end = at + mark_width;
                    let stop = para
                        .tabs
                        .iter()
                        .map(|t| t.position)
                        .find(|t| *t > end)
                        .unwrap_or(end + style.size * 0.25);
                    stop - para.left
                };
                let layout = layout_paragraph(
                    ctx.book,
                    &[TextRun::new(text, style.clone())],
                    &ParagraphOptions::default(),
                );
                let x = if para.rtl && width.is_finite() {
                    width - at - mark_width
                } else {
                    at
                };
                bullet = Some((layout, x));
            }
        }
        let line_height = match para.line {
            Spacing::Percent(p) => LineHeight::Multiple((p - props.line_reduction).max(0.1)),
            Spacing::Points(p) => LineHeight::Exact(p * props.font_scale),
        };
        let options = ParagraphOptions {
            width,
            align: para.align,
            indent: if para.rtl { para.right } else { para.left },
            first_line_indent: if para.rtl { 0.0 } else { first_indent },
            indent_right: if para.rtl { para.left } else { para.right },
            line_height,
            tabs: para.tabs.clone(),
            default_tab: para.default_tab,
            right_to_left: para.rtl,
            empty_style: end.style(ctx, props.font_scale),
        };
        let layout = layout_paragraph(ctx.book, &runs, &options);
        let tallest = runs
            .iter()
            .map(|r| r.style.size)
            .fold(0.0, f32::max)
            .max(if has_text {
                0.0
            } else {
                end.size * props.font_scale
            });
        let resolve = |s: Spacing| match s {
            Spacing::Percent(p) => p * tallest * LINE_FACTOR,
            Spacing::Points(p) => p * props.font_scale,
        };
        out.push(Block {
            layout,
            before: resolve(para.before),
            after: resolve(para.after),
            bullet,
        });
    }
    out
}

fn add_runs(
    ctx: &Ctx<'_>,
    e: &Element,
    base: &RunProps,
    scale: f32,
    fields: &Fields,
    out: &mut Vec<TextRun>,
) {
    let text = match e.local() {
        "r" => e.child("t").map(Element::text).unwrap_or_default(),
        "br" => "\n".to_owned(),
        "fld" => match (e.attr("type"), fields.slide_number) {
            (Some("slidenum"), Some(n)) => n.to_string(),
            _ => e.child("t").map(Element::text).unwrap_or_default(),
        },
        "AlternateContent" => {
            if e.find("oMath").is_some() || e.find("oMathPara").is_some() {
                ctx.note("Equations are drawn as plain text.");
                let mut text = String::new();
                if let Some(math) = e.child("Choice") {
                    math.walk(&mut |e| {
                        if e.name == "m:t" {
                            text.push_str(&e.text());
                        }
                    });
                }
                out.push(TextRun::new(text, base.style(ctx, scale)));
            }
            return;
        }
        _ => return,
    };
    if text.is_empty() {
        return;
    }
    let mut props = base.clone();
    let mut link = None;
    if let Some(own) = e.child("rPr") {
        props.apply(ctx, own);
        if let Some(click) = own.child("hlinkClick") {
            let target = click
                .prefixed("id")
                .filter(|id| !id.is_empty())
                .and_then(|id| ctx.rel(id));
            if let Some(color) = ctx.scheme.named("hlink") {
                props.color = Some(color);
            }
            props.underline = true;
            link = target.filter(|r| r.external).map(|r| r.target);
        }
        if own
            .elements()
            .any(|e| e.is("effectLst") && !e.children.is_empty())
        {
            ctx.note("Shadows and glows on single words are not drawn.");
        }
    }
    let mut style = props.style(ctx, scale);
    style.link = link;
    match props.caps {
        Caps::None => out.push(TextRun::new(text, style)),
        Caps::All => out.push(TextRun::new(text.to_uppercase(), style)),
        Caps::Small => {
            let mut part = String::new();
            let mut lower = false;
            let mut flush = |part: &mut String, lower: bool| {
                if part.is_empty() {
                    return;
                }
                let mut style = style.clone();
                if lower {
                    style.size *= 0.8;
                }
                out.push(TextRun::new(std::mem::take(part), style));
            };
            for c in text.chars() {
                if c.is_lowercase() != lower && c.is_alphabetic() {
                    flush(&mut part, lower);
                    lower = c.is_lowercase();
                }
                part.extend(c.to_uppercase());
            }
            flush(&mut part, lower);
        }
    }
}

/// Text for a bullet character, and whether its own font should draw it. Symbol fonts put pictures
/// on ordinary letters, so those are replaced by the matching Unicode characters.
fn symbol_text(c: &str, font: Option<&str>) -> (String, bool) {
    let family = font.unwrap_or_default().to_lowercase();
    let code = c.chars().next().map_or(0, u32::from);
    let code = if (0xf000..0xf100).contains(&code) {
        code - 0xf000
    } else {
        code
    };
    let mapped = match family.as_str() {
        "wingdings" => match code {
            0x6c => "●",
            0x6e => "■",
            0x6f => "□",
            0x70 => "❐",
            0x71 => "❑",
            0x72 => "❒",
            0x73 => "⬧",
            0x74 => "⧫",
            0x75 => "◆",
            0x76 => "❖",
            0x77 => "⬥",
            0x9f | 0x2022 => "•",
            0xa1 => "○",
            0xa7 => "▪",
            0xa8 => "◻",
            0xd8 => "➢",
            0xe0 => "→",
            0xe8 => "➔",
            0xf0 => "⇨",
            0xfb => "✗",
            0xfc => "✓",
            0xfd => "☒",
            0xfe => "☑",
            _ => "▪",
        },
        "wingdings 2" => match code {
            0x50 => "✓",
            0x52 => "☑",
            0x97 => "●",
            _ => "•",
        },
        "wingdings 3" => "▶",
        "symbol" if code == 0xb7 => "•",
        _ => return (c.to_owned(), font.is_some()),
    };
    (mapped.to_owned(), false)
}

fn number_text(kind: &str, n: u32) -> String {
    let n = n.max(1);
    if kind.starts_with("circleNum") {
        return match n {
            1..=20 => char::from_u32(0x245f + n).map_or_else(|| n.to_string(), String::from),
            _ => format!("({n})"),
        };
    }
    let text = if kind.starts_with("alphaLc") {
        letters(n)
    } else if kind.starts_with("alphaUc") {
        letters(n).to_uppercase()
    } else if kind.starts_with("romanLc") {
        roman(n).to_lowercase()
    } else if kind.starts_with("romanUc") {
        roman(n)
    } else {
        n.to_string()
    };
    if kind.ends_with("ParenBoth") {
        format!("({text})")
    } else if kind.ends_with("ParenR") {
        format!("{text})")
    } else if kind.ends_with("Plain") {
        text
    } else if kind.ends_with("Minus") {
        format!("{text}-")
    } else {
        format!("{text}.")
    }
}

/// `a` to `z`, then `aa` to `zz`, as Office counts.
fn letters(n: u32) -> String {
    let letter = char::from(b'a' + ((n - 1) % 26) as u8);
    letter
        .to_string()
        .repeat(((n - 1) / 26 + 1).min(20) as usize)
}

fn roman(mut n: u32) -> String {
    const PARTS: &[(u32, &str)] = &[
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    n = n.min(9999);
    let mut out = String::new();
    for (value, digits) in PARTS {
        while n >= *value {
            out.push_str(digits);
            n -= value;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_numbers_follow_office_formats() {
        assert_eq!(number_text("arabicPeriod", 3), "3.");
        assert_eq!(number_text("alphaLcParenR", 28), "bb)");
        assert_eq!(number_text("romanUcPeriod", 1994), "MCMXCIV.");
        assert_eq!(number_text("arabicParenBoth", 2), "(2)");
        assert_eq!(number_text("circleNumDbPlain", 1), "①");
    }

    #[test]
    fn symbol_bullets_become_ordinary_characters() {
        assert_eq!(symbol_text("§", Some("Wingdings")).0, "▪");
        assert_eq!(symbol_text("\u{f0fc}", Some("Wingdings")).0, "✓");
        assert_eq!(symbol_text("–", Some("Arial")), ("–".to_owned(), true));
    }
}
