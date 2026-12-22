//! The part of CSS that says how copied text looks.

use std::collections::HashMap;

use super::Align;
use super::lines::{self, Line};

/// Rules kept from the style sheets of one copy.
const MAX_RULES: usize = 5_000;
/// Classes looked at for one element.
const MAX_CLASSES: usize = 12;

/// A length as it is written.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Size {
    Points(f32),
    /// Times the size of the text around it.
    Times(f32),
}

/// `Some(None)` is a color that was taken away.
pub(super) type Paint = Option<Option<[u8; 3]>>;

/// What a declaration block sets. Fields that are `None` are not mentioned in it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Css {
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strike: Option<bool>,
    /// 1 for superscript, -1 for subscript, and 0 for neither.
    pub raised: Option<i8>,
    pub vertical: Option<super::VerticalAlign>,
    pub color: Paint,
    pub background: Paint,
    pub font: Option<String>,
    pub size: Option<Size>,
    pub align: Option<Align>,
    pub hidden: Option<bool>,
    /// Line breaks and spaces count.
    pub pre: Option<bool>,
    pub width: Option<Size>,
    pub height: Option<Size>,
    /// `list-style-type`.
    pub marker: Option<String>,
    /// `mso-list`, such as `l0 level1 lfo1` or `Ignore`.
    pub mso_list: Option<String>,
    pub right_to_left: Option<bool>,
    pub page_break: Option<bool>,
    pub border: Option<bool>,
    /// `Some(None)` is a line that was taken away.
    pub lines: [Option<Option<Line>>; 4],
}

impl Css {
    pub fn parse(text: &str) -> Self {
        let mut css = Self::default();
        for (name, value) in declarations(text) {
            css.set(&name, value);
        }
        css
    }

    /// Adds what a stronger block sets.
    pub fn add(&mut self, over: &Self) {
        macro_rules! take {
            ($($field:ident)*) => {
                $(if over.$field.is_some() {
                    self.$field.clone_from(&over.$field);
                })*
            };
        }
        take!(bold italic underline strike raised vertical color background font size align hidden
            pre width height marker mso_list right_to_left page_break border);
        for (line, over) in self.lines.iter_mut().zip(over.lines) {
            *line = over.or(*line);
        }
    }

    fn set(&mut self, name: &str, value: &str) {
        let lower = value.to_ascii_lowercase();
        let word = lower.as_str();
        match name {
            "font-weight" => self.bold = weight(word),
            "font-style" => self.italic = slant(word),
            "text-decoration" | "text-decoration-line" => {
                self.underline = Some(word.contains("underline"));
                self.strike = Some(word.contains("line-through"));
            }
            "text-underline" => self.underline = Some(word != "none"),
            "text-line-through" => self.strike = Some(word != "none"),
            "vertical-align" => match word {
                "super" | "text-top" => self.raised = Some(1),
                "sub" | "text-bottom" => self.raised = Some(-1),
                "baseline" => self.raised = Some(0),
                "top" => self.vertical = Some(super::VerticalAlign::Top),
                "middle" => self.vertical = Some(super::VerticalAlign::Middle),
                "bottom" => self.vertical = Some(super::VerticalAlign::Bottom),
                _ => {}
            },
            "color" => self.color = color(word).or(self.color),
            "background-color" | "background" | "mso-highlight" => {
                self.background = color(word)
                    .or_else(|| word.split_ascii_whitespace().find_map(color))
                    .or(self.background);
            }
            "font-family" => self.font = family(value).or(self.font.take()),
            "font-size" => self.size = size(word).or(self.size),
            "font" => self.font_shorthand(value),
            "text-align" => {
                self.align = match word {
                    "left" | "start" => Some(Align::Left),
                    "center" | "-webkit-center" => Some(Align::Center),
                    "right" | "end" => Some(Align::Right),
                    "justify" => Some(Align::Justify),
                    _ => self.align,
                }
            }
            "display" => self.hidden = Some(word == "none"),
            "visibility" => self.hidden = Some(word == "hidden"),
            "mso-hide" => self.hidden = Some(word == "all" || word == "screen"),
            "white-space" | "white-space-collapse" => {
                self.pre = Some(word.starts_with("pre") || word.starts_with("break-spaces"));
            }
            "width" => self.width = size(word),
            "height" => self.height = size(word),
            "list-style-type" | "list-style" => self.marker = Some(lower),
            "mso-list" => self.mso_list = Some(lower),
            "direction" => self.right_to_left = Some(word == "rtl"),
            "page-break-before" | "break-before" => {
                self.page_break = Some(matches!(word, "always" | "page"));
            }
            "border" | "border-top" | "border-bottom" | "border-left" | "border-right"
            | "border-style" => {
                let is_drawn = ["solid", "double", "dashed", "dotted"]
                    .iter()
                    .any(|style| word.contains(style));
                let is_drawn = is_drawn && !word.starts_with("0px") && !word.starts_with("0 ");
                self.border = Some(is_drawn || self.border == Some(true));
                for side in lines::sides(name).unwrap_or_default() {
                    self.lines[*side] = Some(lines::line(word));
                }
            }
            _ => {}
        }
    }

    /// `italic bold 12pt/14pt "Times New Roman", serif`.
    fn font_shorthand(&mut self, value: &str) {
        let mut rest = value.trim();
        while let Some((word, after)) = rest.split_once(|c: char| c.is_ascii_whitespace()) {
            let lower = word.to_ascii_lowercase();
            let length = lower.split('/').next().and_then(size);
            // A weight is a number without a unit.
            if let Some(size) = length.filter(|_| !lower.bytes().all(|b| b.is_ascii_digit())) {
                self.size = Some(size);
                self.font = family(after).or(self.font.take());
                return;
            }
            self.bold = weight(&lower).or(self.bold);
            self.italic = slant(&lower).or(self.italic);
            rest = after.trim_start();
        }
    }
}

/// Splits `a: b; c: d`. A semicolon in quotation marks does not end a value.
fn declarations(text: &str) -> impl Iterator<Item = (String, &str)> {
    let mut quote = None;
    let parts = text.split(move |c: char| {
        match quote {
            Some(q) if q == c => quote = None,
            None if c == '"' || c == '\'' => quote = Some(c),
            _ => {}
        }
        c == ';' && quote.is_none()
    });
    parts.filter_map(|part| {
        let (name, value) = part.split_once(':')?;
        let value = value.trim();
        let value = value
            .split_once('!')
            .map_or(value, |(value, _)| value.trim_end());
        Some((name.trim().to_ascii_lowercase(), value))
    })
}

fn weight(word: &str) -> Option<bool> {
    match word {
        "bold" | "bolder" => Some(true),
        "normal" | "lighter" => Some(false),
        _ => word.parse::<f32>().ok().map(|n| n >= 600.0),
    }
}

fn slant(word: &str) -> Option<bool> {
    match word {
        "italic" | "oblique" => Some(true),
        "normal" => Some(false),
        _ => None,
    }
}

/// The first font of a list that is a real one.
fn family(value: &str) -> Option<String> {
    let names = value.split(',').map(|name| {
        name.trim()
            .trim_matches(['"', '\''])
            .trim_start_matches('.')
    });
    let is_real = |name: &&str| {
        let lower = name.to_ascii_lowercase();
        !name.is_empty()
            && name.len() <= 80
            && !name.contains(['<', '>', '(', '\\'])
            && !lower.starts_with("apple")
            && !lower.starts_with("-apple")
            && !lower.starts_with("sfns")
            && !lower.starts_with("ui-")
            && !matches!(
                lower.as_str(),
                "serif"
                    | "sans-serif"
                    | "monospace"
                    | "cursive"
                    | "fantasy"
                    | "system-ui"
                    | "blinkmacsystemfont"
                    | "inherit"
                    | "initial"
                    | "unset"
                    | "segoe ui emoji"
                    | "segoe ui symbol"
            )
    };
    names.into_iter().find(is_real).map(str::to_owned)
}

pub(super) fn size(word: &str) -> Option<Size> {
    let word = word.trim();
    let end = word
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+')))
        .unwrap_or(word.len());
    let Ok(number) = word[..end].parse::<f32>() else {
        let points = match word {
            "xx-small" => 7.0,
            "x-small" => 7.5,
            "small" => 10.0,
            "medium" => 12.0,
            "large" => 13.5,
            "x-large" => 18.0,
            "xx-large" => 24.0,
            "smaller" => return Some(Size::Times(0.83)),
            "larger" => return Some(Size::Times(1.2)),
            _ => return None,
        };
        return Some(Size::Points(points));
    };
    let points = match word[end..].trim() {
        "pt" => number,
        "px" | "" => number * 0.75,
        "in" => number * 72.0,
        "cm" => number * 72.0 / 2.54,
        "mm" => number * 72.0 / 25.4,
        "pc" => number * 12.0,
        "rem" => number * 12.0,
        "em" => return Some(Size::Times(number)),
        "%" => return Some(Size::Times(number / 100.0)),
        _ => return None,
    };
    points.is_finite().then_some(Size::Points(points))
}

const NAMED: &[(&str, u32)] = &[
    ("black", 0x000000),
    ("white", 0xffffff),
    ("red", 0xff0000),
    ("green", 0x008000),
    ("blue", 0x0000ff),
    ("yellow", 0xffff00),
    ("lime", 0x00ff00),
    ("aqua", 0x00ffff),
    ("cyan", 0x00ffff),
    ("fuchsia", 0xff00ff),
    ("magenta", 0xff00ff),
    ("silver", 0xc0c0c0),
    ("gray", 0x808080),
    ("grey", 0x808080),
    ("maroon", 0x800000),
    ("olive", 0x808000),
    ("purple", 0x800080),
    ("teal", 0x008080),
    ("navy", 0x000080),
    ("orange", 0xffa500),
    ("pink", 0xffc0cb),
    ("brown", 0xa52a2a),
    ("gold", 0xffd700),
    ("tomato", 0xff6347),
    ("crimson", 0xdc143c),
    ("coral", 0xff7f50),
    ("salmon", 0xfa8072),
    ("khaki", 0xf0e68c),
    ("indigo", 0x4b0082),
    ("violet", 0xee82ee),
    ("turquoise", 0x40e0d0),
    ("darkblue", 0x00008b),
    ("darkcyan", 0x008b8b),
    ("darkgreen", 0x006400),
    ("darkmagenta", 0x8b008b),
    ("darkred", 0x8b0000),
    ("darkorange", 0xff8c00),
    ("darkgray", 0xa9a9a9),
    ("darkgrey", 0xa9a9a9),
    ("dimgray", 0x696969),
    ("slategray", 0x708090),
    ("lightgray", 0xd3d3d3),
    ("lightgrey", 0xd3d3d3),
    ("lightblue", 0xadd8e6),
    ("lightgreen", 0x90ee90),
    ("lightyellow", 0xffffe0),
    ("skyblue", 0x87ceeb),
    ("steelblue", 0x4682b4),
    ("royalblue", 0x4169e1),
    ("dodgerblue", 0x1e90ff),
    ("forestgreen", 0x228b22),
    ("seagreen", 0x2e8b57),
    ("firebrick", 0xb22222),
    ("chocolate", 0xd2691e),
    ("sienna", 0xa0522d),
    ("tan", 0xd2b48c),
    ("beige", 0xf5f5dc),
    ("ivory", 0xfffff0),
    ("lavender", 0xe6e6fa),
    ("whitesmoke", 0xf5f5f5),
];

/// A color in lower case. `None` when it isn't one, and `Some(None)` for no color.
pub(super) fn color(word: &str) -> Paint {
    let word = word.trim();
    if let Some(hex) = word.strip_prefix('#') {
        return self::hex(hex).map(Some);
    }
    if matches!(
        word,
        "transparent" | "none" | "auto" | "windowtext" | "initial" | "unset" | "currentcolor"
    ) {
        return Some(None);
    }
    let function = word
        .strip_prefix("rgba(")
        .or_else(|| word.strip_prefix("rgb("));
    if let Some(inside) = function {
        let mut numbers = inside
            .trim_end_matches(')')
            .split([',', ' ', '/'])
            .filter(|n| !n.is_empty());
        let mut out = [0; 3];
        for channel in &mut out {
            let text = numbers.next()?;
            let value = match text.strip_suffix('%') {
                Some(share) => share.parse::<f32>().ok()? * 2.55,
                None => text.parse::<f32>().ok()?,
            };
            *channel = value.round() as u8;
        }
        let is_clear = numbers
            .next()
            .is_some_and(|a| a.trim_end_matches('%').parse() == Ok(0.0_f32));
        return Some((!is_clear).then_some(out));
    }
    let (_, rgb) = NAMED.iter().find(|(name, _)| *name == word)?;
    let [_, r, g, b] = rgb.to_be_bytes();
    Some(Some([r, g, b]))
}

fn hex(digits: &str) -> Option<[u8; 3]> {
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0; 3];
    for (i, channel) in out.iter_mut().enumerate() {
        *channel = match digits.len() {
            3 | 4 => u8::from_str_radix(&digits[i..=i], 16).ok()? * 17,
            6 | 8 => u8::from_str_radix(&digits[i * 2..i * 2 + 2], 16).ok()?,
            _ => return None,
        };
    }
    Some(out)
}

/// Rules for a tag, a class, or a tag with a class. Others don't apply to anything here.
#[derive(Debug, Default)]
pub(super) struct Sheet {
    rules: HashMap<String, Css>,
    /// The number format of each level of Word's lists, by names such as `l0:level1`.
    lists: HashMap<String, String>,
    /// AppKit writes sizes in points and calls them pixels.
    pub is_appkit: bool,
}

impl Sheet {
    pub fn read(&mut self, text: &str) {
        let text = text.replace("<!--", "").replace("-->", "");
        let mut plain = String::with_capacity(text.len());
        for (index, part) in text.split("/*").enumerate() {
            // A comment that never ends has no text after it.
            let after = if index == 0 {
                part
            } else {
                part.split_once("*/").map_or("", |(_, after)| after)
            };
            plain.push_str(after);
        }
        let mut rest = plain.as_str();
        while let Some((selectors, after)) = rest.split_once('{') {
            let selectors = selectors.trim();
            let is_group = selectors.starts_with("@media") || selectors.starts_with("@supports");
            let end = if is_group {
                closing(after)
            } else {
                after.find('}')
            };
            let end = end.unwrap_or(after.len());
            let body = &after[..end];
            rest = after.get(end + 1..).unwrap_or_default();
            if self.rules.len() + self.lists.len() > MAX_RULES {
                return;
            }
            if let Some(name) = selectors.strip_prefix("@list") {
                let format = declarations(body)
                    .find(|(name, _)| name == "mso-level-number-format")
                    .map_or("arabic", |(_, format)| format);
                self.lists.insert(
                    name.trim().to_ascii_lowercase(),
                    format.to_ascii_lowercase(),
                );
                continue;
            }
            if selectors.starts_with('@') {
                continue;
            }
            let css = Css::parse(body);
            for selector in selectors.split(',').take(64) {
                let selector = selector.trim();
                if selector == "p.p1" && body.trim_start().starts_with("margin: 0.0px") {
                    self.is_appkit = true;
                }
                let is_simple = !selector.is_empty()
                    && selector.len() < 200
                    && selector.matches('.').count() <= 1
                    && !selector.contains(|c: char| c.is_whitespace() || "#:>[+~*".contains(c));
                if is_simple {
                    let (tag, class) = selector.split_once('.').unwrap_or((selector, ""));
                    let dot = if class.is_empty() { "" } else { "." };
                    let key = format!("{}{dot}{class}", tag.to_ascii_lowercase());
                    self.rules.entry(key).or_default().add(&css);
                }
            }
        }
    }

    /// What the sheets say about an element, the most exact rule last.
    pub fn of(&self, tag: &str, classes: &str) -> Css {
        let mut out = self.rules.get(tag).cloned().unwrap_or_default();
        if self.rules.is_empty() {
            return out;
        }
        for with_tag in [false, true] {
            for class in classes.split_ascii_whitespace().take(MAX_CLASSES) {
                let key = format!("{}.{class}", if with_tag { tag } else { "" });
                if let Some(css) = self.rules.get(&key) {
                    out.add(css);
                }
            }
        }
        out
    }

    pub fn list_format(&self, list: &str, level: &str) -> Option<&str> {
        self.lists
            .get(&format!("{list}:{level}"))
            .map(String::as_str)
    }
}

/// Where the block that is open at the start ends.
fn closing(text: &str) -> Option<usize> {
    let mut depth = 0;
    text.bytes().position(|b| {
        match b {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            _ => {}
        }
        depth < 0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declarations_and_shorthands_are_read() {
        let css = Css::parse(
            "FONT: italic 700 12.0px/14px 'Helvetica Neue', serif; color:rgb(255 0 0 / 50%); background:#FFF url(x) ; text-align: center !important; font-family: \"A;B\"",
        );
        assert_eq!(css.italic, Some(true));
        assert_eq!(css.bold, Some(true));
        assert_eq!(css.size, Some(Size::Points(9.0)));
        assert_eq!(css.color, Some(Some([255, 0, 0])));
        assert_eq!(css.background, Some(Some([255, 255, 255])));
        assert_eq!(css.align, Some(Align::Center));
        assert_eq!(css.font.as_deref(), Some("A;B"));
        assert_eq!(color("rgba(0, 0, 0, 0)"), Some(None));
        assert_eq!(color("#é"), None);
        assert_eq!(
            family("-apple-system, system-ui, Arial").as_deref(),
            Some("Arial")
        );
    }

    #[test]
    fn exact_rules_win() {
        let mut sheet = Sheet::default();
        sheet.read(
            "<!-- /* a */ p.a, .b {color: red; font-weight: bold} .a {color: blue} p {color: green} \
             @media print { p { color: black } } div p {color: pink} @list l0:level1 {mso-level-number-format:bullet;} -->",
        );
        let css = sheet.of("p", "a");
        assert_eq!(css.color, Some(Some([255, 0, 0])));
        assert_eq!(sheet.of("p", "").color, Some(Some([0, 128, 0])));
        assert_eq!(sheet.of("div", "b x").bold, Some(true));
        assert_eq!(sheet.list_format("l0", "level1"), Some("bullet"));
    }
}
