//! List definitions and the labels they produce.

use std::collections::{HashMap, HashSet};

use super::props::{Justify, ParaProps, RunProps, on};
use super::theme::Theme;
use super::xml::{NodeId, Xml};

pub const LEVELS: usize = 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Suffix {
    #[default]
    Tab,
    Space,
    Nothing,
}

#[derive(Debug, Clone, Default)]
pub struct Level {
    pub start: i64,
    /// A `w:numFmt` value.
    pub format: String,
    /// The label with `%1` style placeholders.
    pub text: String,
    pub justify: Option<Justify>,
    pub suffix: Suffix,
    pub para: ParaProps,
    pub run: RunProps,
    /// Counting starts again after a level with a number up to this one. Zero never restarts.
    restart: Option<i64>,
    pub style: Option<String>,
    /// Shows every number in the label as a decimal.
    legal: bool,
}

impl Level {
    pub fn is_bullet(&self) -> bool {
        self.format == "bullet"
    }

    fn read(xml: &Xml, node: NodeId, theme: &Theme) -> Self {
        let number = |tag: &str| xml.val(node, tag).and_then(|v| v.parse::<i64>().ok());
        let props = |tag: &str| xml.child(node, tag);
        Self {
            start: number("start").unwrap_or(0),
            format: xml
                .val(node, "numFmt")
                .map_or_else(|| "decimal".into(), |v| v.into_owned()),
            text: xml
                .val(node, "lvlText")
                .map(|v| v.into_owned())
                .unwrap_or_default(),
            justify: match xml.val(node, "lvlJc").as_deref() {
                Some("right" | "end") => Some(Justify::Right),
                Some("center") => Some(Justify::Center),
                _ => None,
            },
            suffix: match xml.val(node, "suff").as_deref() {
                Some("space") => Suffix::Space,
                Some("nothing") => Suffix::Nothing,
                _ => Suffix::Tab,
            },
            para: props("pPr").map_or_else(Default::default, |p| ParaProps::read(xml, p, theme)),
            run: props("rPr").map_or_else(Default::default, |p| RunProps::read(xml, p, theme)),
            restart: number("lvlRestart"),
            style: xml.val(node, "pStyle").map(|v| v.into_owned()),
            legal: xml
                .child(node, "isLgl")
                .is_some_and(|n| on(xml.attr(n, "val").as_deref())),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct Abstract {
    levels: HashMap<usize, Level>,
    /// The list style that holds the real definition.
    linked_from: Option<String>,
    defines: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct Num {
    abstract_id: i64,
    levels: HashMap<usize, Level>,
    starts: HashMap<usize, i64>,
}

#[derive(Debug, Clone, Default)]
pub struct Numbering {
    abstracts: HashMap<i64, Abstract>,
    nums: HashMap<i64, Num>,
}

fn level_index(xml: &Xml, node: NodeId) -> Option<usize> {
    let index = xml.attr(node, "ilvl")?.parse::<usize>().ok()?;
    (index < LEVELS).then_some(index)
}

impl Numbering {
    pub fn read(xml: &Xml, theme: &Theme) -> Self {
        let mut out = Self::default();
        let id = |node, name: &str| xml.attr(node, name).and_then(|v| v.parse::<i64>().ok());
        for node in xml.all(xml.root(), "abstractNum") {
            let Some(id) = id(node, "abstractNumId") else {
                continue;
            };
            let levels = xml
                .all(node, "lvl")
                .filter_map(|l| Some((level_index(xml, l)?, Level::read(xml, l, theme))))
                .collect();
            let link = |tag: &str| xml.val(node, tag).map(|v| v.into_owned());
            out.abstracts.insert(
                id,
                Abstract {
                    levels,
                    linked_from: link("numStyleLink"),
                    defines: link("styleLink"),
                },
            );
        }
        for node in xml.all(xml.root(), "num") {
            let Some(id) = id(node, "numId") else {
                continue;
            };
            let mut num = Num {
                abstract_id: xml
                    .val(node, "abstractNumId")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(-1),
                ..Num::default()
            };
            for change in xml.all(node, "lvlOverride") {
                let Some(index) = level_index(xml, change) else {
                    continue;
                };
                let start = xml.val(change, "startOverride");
                if let Some(start) = start.and_then(|v| v.parse().ok()) {
                    num.starts.insert(index, start);
                }
                if let Some(level) = xml.child(change, "lvl") {
                    num.levels.insert(index, Level::read(xml, level, theme));
                }
            }
            out.nums.insert(id, num);
        }
        // Follow list styles to the definition they name.
        let links: Vec<(i64, i64)> = out
            .abstracts
            .iter()
            .filter_map(|(id, a)| {
                let style = a.linked_from.as_ref()?;
                let target = out
                    .abstracts
                    .iter()
                    .find(|(_, b)| b.defines.as_ref() == Some(style))?;
                Some((*id, *target.0))
            })
            .collect();
        for num in out.nums.values_mut() {
            if let Some(link) = links.iter().find(|l| l.0 == num.abstract_id) {
                num.abstract_id = link.1;
            }
        }
        out
    }

    pub fn level(&self, num_id: i64, level: usize) -> Option<&Level> {
        let num = self.nums.get(&num_id)?;
        num.levels
            .get(&level)
            .or_else(|| self.abstracts.get(&num.abstract_id)?.levels.get(&level))
    }

    /// The level a list ties to a paragraph style.
    pub fn level_for_style(&self, num_id: i64, style: &str) -> Option<usize> {
        (0..LEVELS).find(|l| {
            self.level(num_id, *l)
                .is_some_and(|level| level.style.as_deref() == Some(style))
        })
    }

    pub fn has(&self, num_id: i64) -> bool {
        self.nums.contains_key(&num_id)
    }
}

/// Counts list items in document order.
#[derive(Debug, Clone, Default)]
pub struct Counters {
    values: HashMap<i64, [Option<i64>; LEVELS]>,
    started: HashSet<(i64, usize)>,
}

impl Counters {
    /// Moves to the next item and returns its label.
    pub fn next(&mut self, numbering: &Numbering, num_id: i64, level: usize) -> Option<String> {
        let num = numbering.nums.get(&num_id)?;
        let definition = numbering.level(num_id, level)?;
        let values = self.values.entry(num.abstract_id).or_default();
        let restart = num
            .starts
            .get(&level)
            .filter(|_| self.started.insert((num_id, level)));
        values[level] = Some(match (restart, values[level]) {
            (Some(start), _) => *start,
            (None, Some(value)) => value.saturating_add(1),
            (None, None) => definition.start,
        });
        for deeper in level + 1..LEVELS {
            let after = numbering
                .level(num_id, deeper)
                .and_then(|l| l.restart)
                .unwrap_or(LEVELS as i64);
            if (level as i64) < after {
                values[deeper] = None;
            }
        }
        let mut label = String::new();
        let mut rest = definition.text.as_str();
        while let Some(at) = rest.find('%') {
            label.push_str(&rest[..at]);
            let digit = rest[at + 1..].chars().next().and_then(|c| c.to_digit(10));
            match digit {
                Some(n) if n >= 1 => {
                    let source = n as usize - 1;
                    let other = numbering.level(num_id, source);
                    let value = values[source].unwrap_or_else(|| other.map_or(1, |l| l.start));
                    let format = match other {
                        Some(_) if definition.legal && source != level => "decimal",
                        Some(l) => &l.format,
                        None => "decimal",
                    };
                    label.push_str(&format_number(value, format));
                    rest = &rest[at + 2..];
                }
                _ => {
                    label.push('%');
                    rest = &rest[at + 1..];
                }
            }
        }
        label.push_str(rest);
        Some(label)
    }
}

/// A number in one of Word's number formats.
pub fn format_number(value: i64, format: &str) -> String {
    match format {
        "upperRoman" => roman(value),
        "lowerRoman" => roman(value).to_lowercase(),
        "upperLetter" => letters(value),
        "lowerLetter" => letters(value).to_lowercase(),
        "decimalZero" => format!("{value:02}"),
        "ordinal" => {
            let suffix = match (value % 10, value % 100) {
                (_, 11..=13) => "th",
                (1, _) => "st",
                (2, _) => "nd",
                (3, _) => "rd",
                _ => "th",
            };
            format!("{value}{suffix}")
        }
        "numberInDash" => format!("- {value} -"),
        "none" => String::new(),
        "bullet" => "\u{2022}".into(),
        "chicago" => {
            let marks = ["*", "\u{2020}", "\u{2021}", "\u{a7}"];
            let index = (value.max(1) - 1) as usize;
            marks[index % 4].repeat((index / 4 + 1).min(8))
        }
        _ => value.to_string(),
    }
}

fn roman(value: i64) -> String {
    if !(1..=4999).contains(&value) {
        return value.to_string();
    }
    let mut left = value;
    let mut out = String::new();
    for (amount, digits) in [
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
    ] {
        while left >= amount {
            out.push_str(digits);
            left -= amount;
        }
    }
    out
}

/// A to Z, then AA to ZZ, as Word counts.
fn letters(value: i64) -> String {
    if !(1..=780).contains(&value) {
        return value.to_string();
    }
    let index = (value - 1) as usize;
    let letter = char::from(b'A' + (index % 26) as u8);
    std::iter::repeat_n(letter, index / 26 + 1).collect()
}

/// Bullets drawn with the Symbol or Wingdings font as characters any font has.
pub fn symbol_char(font: &str, c: char) -> char {
    let code = u32::from(c);
    let code = if (0xf000..=0xf0ff).contains(&code) {
        code - 0xf000
    } else {
        code
    };
    let font = font.to_ascii_lowercase();
    if font.contains("wingdings") {
        return match code {
            0x6c | 0x9f => '\u{25cf}',
            0x6e | 0xa7 => '\u{25aa}',
            0x6f | 0xa8 | 0x71 | 0x72 => '\u{25a1}',
            0x75 | 0x76 | 0x77 => '\u{25c6}',
            0xd8 => '\u{27a2}',
            0xe0 | 0xe8 | 0xf0 => '\u{2192}',
            0xfc => '\u{2713}',
            0xfb => '\u{2717}',
            0xfe => '\u{2611}',
            0xfd => '\u{2612}',
            0x4a => '\u{263a}',
            0xab => '\u{2605}',
            0xa1 => '\u{25cb}',
            0x46 => '\u{261e}',
            _ if c.is_ascii_graphic() || code >= 0x80 || code < 0x20 => '\u{25aa}',
            _ => '\u{25aa}',
        };
    }
    if font == "symbol" || (0xf000..=0xf0ff).contains(&u32::from(c)) {
        const GREEK: &str = "\u{391}\u{392}\u{3a7}\u{394}\u{395}\u{3a6}\u{393}\u{397}\u{399}\u{3d1}\u{39a}\u{39b}\u{39c}\u{39d}\u{39f}\u{3a0}\u{398}\u{3a1}\u{3a3}\u{3a4}\u{3a5}\u{3c2}\u{3a9}\u{39e}\u{3a8}\u{396}";
        const SMALL: &str = "\u{3b1}\u{3b2}\u{3c7}\u{3b4}\u{3b5}\u{3c6}\u{3b3}\u{3b7}\u{3b9}\u{3d5}\u{3ba}\u{3bb}\u{3bc}\u{3bd}\u{3bf}\u{3c0}\u{3b8}\u{3c1}\u{3c3}\u{3c4}\u{3c5}\u{3d6}\u{3c9}\u{3be}\u{3c8}\u{3b6}";
        return match code {
            0x41..=0x5a => GREEK.chars().nth(code as usize - 0x41).unwrap_or(c),
            0x61..=0x7a => SMALL.chars().nth(code as usize - 0x61).unwrap_or(c),
            0xb7 => '\u{2022}',
            0xb0 => '\u{b0}',
            0xb1 => '\u{b1}',
            0xb3 => '\u{2265}',
            0xa3 => '\u{2264}',
            0xb9 => '\u{2260}',
            0xbb => '\u{2248}',
            0xa5 => '\u{221e}',
            0xb4 => '\u{d7}',
            0xb8 => '\u{f7}',
            0xae => '\u{2192}',
            0xac => '\u{2190}',
            0xde => '\u{21d2}',
            0xe5 => '\u{2211}',
            0xf2 => '\u{222b}',
            0xd6 => '\u{221a}',
            0x2d => '\u{2212}',
            0x20..=0x7e => char::from_u32(code).unwrap_or(c),
            _ => '\u{2022}',
        };
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_follow_levels_overrides_and_formats() {
        let xml = Xml::parse(
            r#"<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
            <w:abstractNum w:abstractNumId="4">
              <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="upperRoman"/><w:lvlText w:val="%1."/></w:lvl>
              <w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:isLgl/><w:lvlText w:val="%1.%2)"/></w:lvl>
            </w:abstractNum>
            <w:num w:numId="1"><w:abstractNumId w:val="4"/></w:num>
            <w:num w:numId="2"><w:abstractNumId w:val="4"/><w:lvlOverride w:ilvl="0"><w:startOverride w:val="9"/></w:lvlOverride></w:num>
            </w:numbering>"#,
        )
        .unwrap();
        let numbering = Numbering::read(&xml, &Theme::default());
        let mut counters = Counters::default();
        let mut label = |num, level| counters.next(&numbering, num, level).unwrap();
        assert_eq!(label(1, 0), "I.");
        assert_eq!(label(1, 1), "1.1)");
        assert_eq!(label(1, 1), "1.2)");
        assert_eq!(label(1, 0), "II.");
        assert_eq!(label(1, 1), "2.1)");
        assert_eq!(label(2, 0), "IX.");
        assert_eq!(label(2, 0), "X.");
        assert_eq!(format_number(28, "upperLetter"), "BB");
        assert_eq!(format_number(12, "ordinal"), "12th");
    }
}
