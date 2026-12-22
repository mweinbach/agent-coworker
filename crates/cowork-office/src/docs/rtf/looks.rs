//! Formatting of text and paragraphs.
//!
//! The format says everything that differs from its own defaults at each place, also when a style
//! says it already. A .docx says only what differs from the style, so that a change of the style
//! shows. [`text_beyond`] and [`para_beyond`] find that difference.

use std::sync::Arc;

use super::super::wml::{
    Border, Chars, Edges, Fonts, Frame, Paint, Para, Shade, Tab, highlight_name,
};

/// Text is 12 points unless a file says otherwise.
pub const USUAL_SIZE: u16 = 24;
const MAX_TABS: usize = 64;

/// The nearest shading pattern for hundredths of a percent.
pub fn pattern(share: i32) -> &'static str {
    const NAMES: [(i32, &str); 24] = [
        (500, "pct5"),
        (1000, "pct10"),
        (1250, "pct12"),
        (1500, "pct15"),
        (2000, "pct20"),
        (2500, "pct25"),
        (3000, "pct30"),
        (3500, "pct35"),
        (3750, "pct37"),
        (4000, "pct40"),
        (4500, "pct45"),
        (5000, "pct50"),
        (5500, "pct55"),
        (6000, "pct60"),
        (6250, "pct62"),
        (6500, "pct65"),
        (7000, "pct70"),
        (7500, "pct75"),
        (8000, "pct80"),
        (8500, "pct85"),
        (8750, "pct87"),
        (9000, "pct90"),
        (9500, "pct95"),
        (10_000, "solid"),
    ];
    match share {
        ..250 => "clear",
        _ => {
            let near = NAMES
                .iter()
                .min_by_key(|(at, _)| (at - share.min(10_000)).abs());
            near.map_or("clear", |n| n.1)
        }
    }
}

/// Shading put together from its color words.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Shading {
    pub share: i32,
    pub front: Paint,
    pub back: Paint,
}

impl Shading {
    pub fn shade(self) -> Option<Shade> {
        let pattern = pattern(self.share);
        let is_plain = pattern == "clear" && self.back == Paint::Auto;
        (!is_plain).then_some(Shade {
            pattern,
            front: self.front,
            back: self.back,
        })
    }
}

pub fn border_style(word: &str) -> Option<&'static str> {
    Some(match word.strip_prefix("brdr")? {
        "s" | "sh" | "hair" => "single",
        "th" => "thick",
        "db" => "double",
        "dot" => "dotted",
        "dash" => "dashed",
        "dashsm" => "dashSmallGap",
        "dashd" => "dotDash",
        "dashdd" => "dotDotDash",
        "triple" => "triple",
        "tnthsg" => "thickThinSmallGap",
        "thtnsg" => "thinThickSmallGap",
        "tnthtnsg" => "thinThickThinSmallGap",
        "tnthmg" => "thickThinMediumGap",
        "thtnmg" => "thinThickMediumGap",
        "tnthtnmg" => "thinThickThinMediumGap",
        "tnthlg" => "thickThinLargeGap",
        "thtnlg" => "thinThickLargeGap",
        "tnthtnlg" => "thinThickThinLargeGap",
        "wavy" => "wave",
        "wavydb" => "doubleWave",
        "dashdotstr" => "dashDotStroked",
        "emboss" => "threeDEmboss",
        "engrave" => "threeDEngrave",
        "outset" => "outset",
        "inset" => "inset",
        "none" | "nil" | "tbl" => "nil",
        _ => return None,
    })
}

/// Applies a word about a border. False when it is about something else.
pub fn apply_border(
    borders: &mut [&mut Option<Border>],
    word: &str,
    number: i32,
    color: Paint,
) -> bool {
    let style = border_style(word);
    if style.is_none() && !matches!(word, "brdrw" | "brsp" | "brdrcf") {
        return false;
    }
    for border in borders {
        let border = border.get_or_insert(Border {
            style: "single",
            size: 4,
            ..Border::NONE
        });
        match word {
            "brdrw" => border.size = (number.clamp(0, 240) * 2 / 5) as u8,
            "brsp" => border.space = (number.clamp(0, 620) / 20) as u8,
            "brdrcf" => border.color = color,
            _ => {
                border.style = style.unwrap_or("single");
                border.shadow |= word == "brdrsh";
            }
        }
    }
    true
}

fn underline(word: &str) -> Option<&'static str> {
    Some(match word {
        "ul" => "single",
        "ulw" => "words",
        "uld" => "dotted",
        "uldash" => "dash",
        "uldashd" => "dotDash",
        "uldashdd" => "dotDotDash",
        "uldb" => "double",
        "ulth" => "thick",
        "ulwave" => "wave",
        "ulldash" => "dashLong",
        "ulthd" => "dottedHeavy",
        "ulthdash" => "dashedHeavy",
        "ulthdashd" => "dashDotHeavy",
        "ulthdashdd" => "dashDotDotHeavy",
        "ulthldash" => "dashLongHeavy",
        "ulhwave" => "wavyHeavy",
        "ululdbwave" => "wavyDouble",
        _ => return None,
    })
}

/// Which characters the next associated font and its settings are for.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Script {
    #[default]
    Main,
    Low,
    High,
    EastAsian,
    /// Text that runs from right to left.
    Complex,
}

/// Text formatting as the control words add up to it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CharLook {
    pub chars: Chars,
    /// The number of the main font, and of a character style.
    pub font: i32,
    pub style: Option<i32>,
    script: Script,
    shading: Shading,
    pub inserted: Option<(i32, i32)>,
    pub deleted: Option<(i32, i32)>,
}

/// What the words need from the tables of the file.
pub struct Known<'a> {
    pub font: &'a dyn Fn(i32) -> Option<Arc<str>>,
    pub is_east_asian: &'a dyn Fn(i32) -> bool,
    pub color: &'a dyn Fn(i32) -> Paint,
}

/// The highlight pen with this color, if there is one.
fn pen(color: Paint) -> Option<&'static str> {
    const PENS: [[u8; 3]; 16] = [
        [0, 0, 0],
        [0, 0, 255],
        [0, 255, 255],
        [0, 255, 0],
        [255, 0, 255],
        [255, 0, 0],
        [255, 255, 0],
        [255, 255, 255],
        [0, 0, 128],
        [0, 128, 128],
        [0, 128, 0],
        [128, 0, 128],
        [128, 0, 0],
        [128, 128, 0],
        [128, 128, 128],
        [192, 192, 192],
    ];
    let Paint::Rgb(color) = color else {
        return None;
    };
    let index = PENS.iter().position(|p| *p == color)?;
    Some(highlight_name(index as u8 + 1))
}

impl CharLook {
    pub fn new(chars: Chars, font: i32) -> Self {
        Self {
            chars,
            font,
            ..Self::default()
        }
    }

    /// Applies a control word. False when it says nothing about text.
    pub fn apply(&mut self, word: &str, value: Option<i32>, known: &Known<'_>) -> bool {
        let on = value != Some(0);
        let number = value.unwrap_or(0);
        let size = u16::try_from(number)
            .ok()
            .filter(|s| (2..=3276).contains(s));
        let chars = &mut self.chars;
        match word {
            "b" => {
                chars.bold = Some(on);
                if chars.rtl == Some(true) {
                    chars.bold_complex = Some(on);
                }
            }
            "i" => {
                chars.italic = Some(on);
                if chars.rtl == Some(true) {
                    chars.italic_complex = Some(on);
                }
            }
            "ab" if self.script == Script::Complex => chars.bold_complex = Some(on),
            "ai" if self.script == Script::Complex => chars.italic_complex = Some(on),
            "caps" => chars.caps = Some(on),
            "scaps" => chars.small_caps = Some(on),
            "strike" => chars.strike = Some(on),
            "striked" => chars.double_strike = Some(on),
            "outl" => chars.outline = Some(on),
            "shad" => chars.shadow = Some(on),
            "embo" => chars.emboss = Some(on),
            "impr" => chars.imprint = Some(on),
            "v" => chars.hidden = Some(on),
            "super" => chars.vertical = Some(if on { "superscript" } else { "baseline" }),
            "sub" => chars.vertical = Some(if on { "subscript" } else { "baseline" }),
            "nosupersub" => chars.vertical = None,
            "up" => chars.raised = Some(value.unwrap_or(6)).filter(|r| *r != 0),
            "dn" => chars.raised = Some(-value.unwrap_or(6)).filter(|r| *r != 0),
            "ulnone" => chars.underline = None,
            "ulc" => chars.underline_color = Some((known.color)(number)),
            "fs" => {
                chars.size = size.or(chars.size);
                if chars.rtl == Some(true) {
                    chars.size_complex = chars.size;
                }
            }
            "afs" if self.script == Script::Complex => {
                chars.size_complex = size.or(chars.size_complex);
            }
            "f" => {
                self.font = number;
                let font = (known.font)(number);
                if font.is_some() {
                    let fonts = &mut chars.fonts;
                    fonts.latin.clone_from(&font);
                    fonts.other.clone_from(&font);
                    if self.script == Script::EastAsian || (known.is_east_asian)(number) {
                        fonts.east_asia.clone_from(&font);
                    }
                    if chars.rtl == Some(true) {
                        fonts.complex = font;
                    }
                }
            }
            "af" => {
                let font = (known.font)(number);
                let place = match self.script {
                    Script::Main => None,
                    Script::Low => Some(&mut chars.fonts.latin),
                    Script::High => Some(&mut chars.fonts.other),
                    Script::EastAsian => Some(&mut chars.fonts.east_asia),
                    Script::Complex => Some(&mut chars.fonts.complex),
                };
                if let Some(place) = place.filter(|_| font.is_some()) {
                    *place = font;
                }
            }
            "loch" => self.script = Script::Low,
            "hich" => self.script = Script::High,
            "dbch" => self.script = Script::EastAsian,
            "rtlch" | "ltrch" => {
                chars.rtl = (word == "rtlch").then_some(true);
                self.script = Script::Main;
            }
            "fcs" => {
                self.script = if number == 1 {
                    Script::Complex
                } else {
                    Script::Main
                };
            }
            "cf" => {
                let color = (known.color)(number);
                chars.color = (color != Paint::Auto).then_some(color);
            }
            "highlight" | "cb" | "chcbpat" => {
                let color = (known.color)(number);
                chars.highlight = pen(color).filter(|_| word == "highlight");
                if chars.highlight.is_none() {
                    self.shading.back = color;
                    chars.shade = self.shading.shade();
                }
            }
            "chcfpat" | "chshdng" => {
                if word == "chshdng" {
                    self.shading.share = number;
                } else {
                    self.shading.front = (known.color)(number);
                }
                chars.shade = self.shading.shade();
            }
            "expndtw" => chars.spacing = Some(number).filter(|n| *n != 0),
            // The same in quarter points, for readers that don't know the other.
            "expnd" => chars.spacing = Some(number.saturating_mul(5)).filter(|n| *n != 0),
            "charscalex" => {
                chars.scale = u16::try_from(number).ok().filter(|s| !matches!(s, 0 | 100));
            }
            "kerning" => chars.kern = u16::try_from(number).ok().filter(|k| *k != 0),
            "lang" => {
                let name = u16::try_from(number)
                    .ok()
                    .and_then(super::super::codepage::language);
                chars.language = name.map(Into::into);
            }
            "cs" => self.style = Some(number),
            "revised" => self.inserted = on.then_some((0, 0)),
            "deleted" => self.deleted = on.then_some((0, 0)),
            "revauth" => self.inserted.get_or_insert_default().0 = number,
            "revdttm" => self.inserted.get_or_insert_default().1 = number,
            "revauthdel" => self.deleted.get_or_insert_default().0 = number,
            "revdttmdel" => self.deleted.get_or_insert_default().1 = number,
            _ => match underline(word) {
                Some(kind) => chars.underline = on.then_some(kind),
                None => return false,
            },
        }
        true
    }
}

/// Paragraph formatting as the control words add up to it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParaLook {
    pub para: Para,
    pub style: i32,
    pub in_table: bool,
    /// How many tables it is in, when the file says so.
    pub depth: Option<i32>,
    pub list: Option<i32>,
    pub level: u8,
    shading: Shading,
    /// The next tab stop.
    tab: Option<(&'static str, &'static str)>,
    line: (i32, bool),
}

impl ParaLook {
    fn frame(&mut self) -> &mut Frame {
        self.para.frame.get_or_insert_default()
    }

    fn add_tab(&mut self, position: i32, align: &'static str) {
        let (_, leader) = self.tab.take().unwrap_or(("left", "none"));
        if self.para.tabs.len() < MAX_TABS {
            self.para.tabs.push(Tab {
                position,
                align,
                leader,
            });
        }
    }

    fn set_line(&mut self) {
        let (height, is_share) = self.line;
        self.para.line = match height {
            0 => None,
            _ if is_share => Some((height.abs(), "auto")),
            ..0 => Some((height.saturating_neg(), "exact")),
            _ => Some((height, "atLeast")),
        };
    }

    /// Applies a control word. False when it says nothing about paragraphs.
    pub fn apply(&mut self, word: &str, value: Option<i32>, color: &dyn Fn(i32) -> Paint) -> bool {
        let on = value != Some(0);
        let number = value.unwrap_or(0);
        let para = &mut self.para;
        match word {
            "s" => self.style = number,
            "ql" | "qc" | "qr" | "qj" | "qd" => {
                para.align = match word {
                    "qc" => Some("center"),
                    "qr" => Some("right"),
                    "qj" => Some("both"),
                    "qd" => Some("distribute"),
                    _ => None,
                };
            }
            "li" => para.left = Some(number),
            "ri" => para.right = Some(number),
            "fi" => para.first = Some(number),
            "sb" => para.before = Some(number),
            "sa" => para.after = Some(number),
            "sbauto" => para.before_auto = Some(on),
            "saauto" => para.after_auto = Some(on),
            "sl" => {
                self.line.0 = number;
                self.set_line();
            }
            "slmult" => {
                self.line.1 = number == 1;
                self.set_line();
            }
            "keep" => para.keep_lines = Some(on),
            "keepn" => para.keep_next = Some(on),
            "pagebb" => para.page_break_before = Some(on),
            "widctlpar" => para.widow_control = Some(true),
            "nowidctlpar" => para.widow_control = Some(false),
            "contextualspace" => para.contextual = Some(on),
            "noline" => para.no_line_numbers = Some(true),
            "hyphpar" => para.no_hyphens = Some(!on),
            "outlinelevel" => para.outline = u8::try_from(number).ok().filter(|l| *l < 9),
            "rtlpar" => para.rtl = Some(true),
            "ltrpar" => para.rtl = None,
            "cbpat" => {
                self.shading.back = color(number);
                para.shade = self.shading.shade();
            }
            "cfpat" => {
                self.shading.front = color(number);
                para.shade = self.shading.shade();
            }
            "shading" => {
                self.shading.share = number;
                para.shade = self.shading.shade();
            }
            "tqr" | "tqc" | "tqdec" => {
                let leader = self.tab.map_or("none", |t| t.1);
                let align = match word {
                    "tqr" => "right",
                    "tqc" => "center",
                    _ => "decimal",
                };
                self.tab = Some((align, leader));
            }
            "tldot" | "tlmdot" | "tlhyph" | "tlul" | "tlth" | "tleq" => {
                let align = self.tab.map_or("left", |t| t.0);
                let leader = match word {
                    "tldot" => "dot",
                    "tlmdot" => "middleDot",
                    "tlul" => "underscore",
                    "tlth" => "heavy",
                    _ => "hyphen",
                };
                self.tab = Some((align, leader));
            }
            "tx" => {
                let align = self.tab.map_or("left", |t| t.0);
                self.add_tab(number, align);
            }
            "tb" => self.add_tab(number, "bar"),
            "intbl" => self.in_table = on,
            "itap" => self.depth = Some(number),
            "ls" => self.list = Some(number).filter(|n| *n != 0),
            "ilvl" => self.level = number.clamp(0, 8) as u8,
            "absw" => self.frame().width = Some(number).filter(|w| *w > 0),
            "absh" => {
                self.frame().height =
                    (number != 0).then_some((number.saturating_abs(), number < 0));
            }
            "phmrg" | "phpg" | "phcol" => {
                self.frame().horizontal = Some(match word {
                    "phmrg" => "margin",
                    "phpg" => "page",
                    _ => "text",
                });
            }
            "pvmrg" | "pvpg" | "pvpara" => {
                self.frame().vertical = Some(match word {
                    "pvmrg" => "margin",
                    "pvpg" => "page",
                    _ => "text",
                });
            }
            "posx" | "posnegx" => self.frame().x = Some(Ok(number)),
            "posy" | "posnegy" => self.frame().y = Some(Ok(number)),
            "posxc" => self.frame().x = Some(Err("center")),
            "posxr" => self.frame().x = Some(Err("right")),
            "posxl" => self.frame().x = Some(Err("left")),
            "posyc" => self.frame().y = Some(Err("center")),
            "posyt" => self.frame().y = Some(Err("top")),
            "posyb" => self.frame().y = Some(Err("bottom")),
            "dfrmtxtx" => self.frame().space_h = Some(number),
            "dfrmtxty" => self.frame().space_v = Some(number),
            "nowrap" => self.frame().wrap = Some("notBeside"),
            "dropcapli" => {
                let margin = self.frame().drop_cap.is_some_and(|d| d.1);
                self.frame().drop_cap = Some((number.clamp(1, 10) as u8, margin));
            }
            "dropcapt" => {
                let lines = self.frame().drop_cap.map_or(3, |d| d.0);
                self.frame().drop_cap = Some((lines, number == 2));
            }
            _ => return false,
        }
        true
    }
}

/// What `own` says that the styles under it don't. `style` is the paragraph style and `run` the
/// character style.
pub fn text_beyond(own: &Chars, style: &Chars, run: Option<&Chars>) -> Chars {
    let off = Chars {
        bold: Some(false),
        bold_complex: Some(false),
        italic: Some(false),
        italic_complex: Some(false),
        caps: Some(false),
        small_caps: Some(false),
        strike: Some(false),
        double_strike: Some(false),
        outline: Some(false),
        shadow: Some(false),
        emboss: Some(false),
        imprint: Some(false),
        hidden: Some(false),
        rtl: Some(false),
        color: Some(Paint::Auto),
        spacing: Some(0),
        scale: Some(100),
        kern: Some(0),
        raised: Some(0),
        size: Some(USUAL_SIZE),
        highlight: Some("none"),
        underline: Some("none"),
        border: Some(Border::NONE),
        shade: Some(Shade::solid(Paint::Auto)),
        vertical: Some("baseline"),
        ..Chars::default()
    };
    let none = Chars::default();
    let run = run.unwrap_or(&none);
    let mut out = Chars::default();
    // Switches of the two styles cancel each other out.
    macro_rules! switches {
        ($($field:ident),+) => { $(
            let both = style.$field.unwrap_or(false) ^ run.$field.unwrap_or(false);
            if own.$field.unwrap_or(false) != both {
                out.$field = own.$field.or(off.$field);
            }
        )+ };
    }
    macro_rules! values {
        ($($field:ident).+; $($more:tt)*) => {
            let under = run.$($field).+.clone().or_else(|| style.$($field).+.clone());
            let value = own.$($field).+.clone().or_else(|| off.$($field).+.clone());
            if value != under.or_else(|| off.$($field).+.clone()) {
                out.$($field).+ = value;
            }
            values!($($more)*);
        };
        () => {};
    }
    switches!(
        bold,
        bold_complex,
        italic,
        italic_complex,
        caps,
        small_caps,
        strike,
        outline,
        shadow,
        emboss,
        imprint,
        hidden
    );
    values!(
        fonts.latin; fonts.other; fonts.east_asia; fonts.complex; double_strike; rtl; color;
        spacing; scale; kern; raised; size; size_complex; highlight; underline; underline_color;
        border; shade; vertical; language;
    );
    out
}

fn edges_beyond(own: &Edges, under: &Edges) -> Edges {
    let one = |own: Option<Border>, under: Option<Border>| {
        let own = own.unwrap_or(Border::NONE);
        (own != under.unwrap_or(Border::NONE)).then_some(own)
    };
    Edges {
        top: one(own.top, under.top),
        left: one(own.left, under.left),
        bottom: one(own.bottom, under.bottom),
        right: one(own.right, under.right),
        inside_h: one(own.inside_h, under.inside_h),
        inside_v: None,
    }
}

/// What `own` says that its style doesn't.
pub fn para_beyond(own: &Para, style: &Para) -> Para {
    let off = Para {
        keep_next: Some(false),
        keep_lines: Some(false),
        page_break_before: Some(false),
        no_line_numbers: Some(false),
        shade: Some(Shade::solid(Paint::Auto)),
        no_hyphens: Some(false),
        rtl: Some(false),
        before: Some(0),
        after: Some(0),
        before_auto: Some(false),
        after_auto: Some(false),
        line: Some((240, "auto")),
        left: Some(0),
        right: Some(0),
        first: Some(0),
        contextual: Some(false),
        align: Some("left"),
        outline: Some(9),
        list: Some((0, 0)),
        ..Para::default()
    };
    let mut out = Para {
        frame: own.frame.clone(),
        borders: edges_beyond(&own.borders, &style.borders),
        ..Para::default()
    };
    macro_rules! values {
        ($($field:ident),+) => { $(
            let value = own.$field.or(off.$field);
            if value != style.$field.or(off.$field) {
                out.$field = value;
            }
        )+ };
    }
    values!(
        keep_next,
        keep_lines,
        page_break_before,
        widow_control,
        list,
        no_line_numbers,
        shade,
        no_hyphens,
        rtl,
        before,
        after,
        before_auto,
        after_auto,
        line,
        left,
        right,
        first,
        contextual,
        align,
        outline
    );
    if own.tabs != style.tabs {
        out.tabs.clone_from(&own.tabs);
        for tab in &style.tabs {
            if !own.tabs.iter().any(|t| t.position == tab.position) {
                out.tabs.push(Tab {
                    align: "clear",
                    leader: "none",
                    ..*tab
                });
            }
        }
    }
    // The indents of a list win over those of the style, so the paragraph has to repeat its own.
    if own.list.is_some() {
        out.left = own.left.or(off.left);
        out.first = own.first.or(off.first);
    }
    out
}

/// The formatting of text that nothing says more about.
pub fn usual(font: Option<Arc<str>>) -> Chars {
    Chars {
        fonts: font.map(|f| Fonts::all(&f)).unwrap_or_default(),
        size: Some(USUAL_SIZE),
        ..Chars::default()
    }
}
