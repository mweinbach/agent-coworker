//! The tables at the start of a file: fonts, colors, styles, and lists.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::super::codepage;
use super::super::wml::{
    Chars, Fonts, List, ListLevel, ListUse, Paint, Para, Style, StyleKind, number_format,
    para_beyond, style_id, text_beyond,
};
use super::looks::Known;

const MAX_COLORS: usize = 10_000;
const MAX_FONTS: usize = 10_000;
const MAX_STYLES: usize = 4096;
const MAX_LISTS: usize = 5000;
/// Styles based on each other past this many are taken for a loop.
const MAX_CHAIN: usize = 32;

#[derive(Debug, Clone, Default)]
pub struct Font {
    name: Option<Arc<str>>,
    pub page: Option<u16>,
}

#[derive(Debug)]
struct Entry {
    kind: StyleKind,
    id: Arc<str>,
    name: String,
    base: Option<i32>,
    next: Option<i32>,
    para: Para,
    list: Option<(i32, u8)>,
    chars: Chars,
}

/// A style as its group says it.
#[derive(Debug, Clone, Default)]
pub struct NewStyle {
    pub number: i32,
    pub is_character: bool,
    /// Table and section styles, whose formatting the text repeats.
    pub is_other: bool,
    pub base: Option<i32>,
    pub next: Option<i32>,
}

/// How a list differs where it is used: the level, where it starts, and another look.
pub type LevelChange = (u8, Option<i32>, Option<ListLevel>);

#[derive(Debug, Default)]
pub struct Tables {
    fonts: HashMap<i32, Font>,
    colors: Vec<Paint>,
    styles: HashMap<i32, Entry>,
    /// The numbers of the styles in the order of the file.
    order: Vec<i32>,
    used_ids: HashSet<String>,
    pub lists: Vec<List>,
    /// The place of each list by the number that the file gives it.
    list_ids: HashMap<i32, usize>,
    pub uses: Vec<ListUse>,
    use_ids: HashMap<i32, u32>,
    /// The formatting of text that nothing says more about.
    pub chars: Chars,
    pub authors: Vec<String>,
}

/// The family of a font. Mac programs write the name of the exact font, such as `Times-Bold`.
fn family(name: &str) -> &str {
    let (base, face) = name.split_once('-').unwrap_or((name, ""));
    let face = face.trim_end_matches("MT");
    let is_face = matches!(
        face,
        "" | "Roman" | "Regular" | "Bold" | "Italic" | "Oblique" | "BoldItalic" | "BoldOblique"
    );
    match base {
        _ if !is_face => name,
        "ArialMT" => "Arial",
        "TimesNewRomanPS" | "TimesNewRomanPSMT" => "Times New Roman",
        "CourierNewPS" | "CourierNewPSMT" => "Courier New",
        "HelveticaNeue" => "Helvetica Neue",
        base => base,
    }
}

impl Tables {
    pub fn add_font(&mut self, number: i32, name: &str, page: Option<u16>) {
        let name = name.trim().trim_end_matches(';').trim();
        let is_new = !self.fonts.contains_key(&number);
        // Groups in the group of a font end it too, and then nothing is left at its own end.
        if (is_new || !name.is_empty()) && self.fonts.len() < MAX_FONTS {
            let name = (!name.is_empty()).then(|| family(name).into());
            self.fonts.insert(number, Font { name, page });
        }
    }

    pub fn font_name(&self, number: i32) -> Option<Arc<str>> {
        self.fonts.get(&number)?.name.clone()
    }

    pub fn font_page(&self, number: i32) -> Option<u16> {
        self.fonts.get(&number)?.page
    }

    pub fn add_color(&mut self, color: Paint) {
        if self.colors.len() < MAX_COLORS {
            self.colors.push(color);
        }
    }

    pub fn color(&self, number: i32) -> Paint {
        let index = usize::try_from(number).ok();
        let color = index.and_then(|i| self.colors.get(i));
        color.copied().unwrap_or_default()
    }

    /// Hands out what control words refer to.
    pub fn known<R>(&self, then: impl FnOnce(&Known<'_>) -> R) -> R {
        then(&Known {
            font: &|n| self.font_name(n),
            is_east_asian: &|n| matches!(self.font_page(n), Some(932 | 936 | 949 | 950)),
            color: &|n| self.color(n),
        })
    }

    pub fn add_style(
        &mut self,
        new: &NewStyle,
        name: &str,
        para: Para,
        list: Option<(i32, u8)>,
        chars: Chars,
    ) {
        if new.is_other || self.order.len() >= MAX_STYLES || self.styles.contains_key(&new.number) {
            return;
        }
        // Other names for the style follow a comma.
        let name = name.trim().trim_end_matches(';');
        let name = name.split(',').next().unwrap_or_default().trim();
        let name = match (name, new.number, new.is_character) {
            ("", 0, false) => "Normal",
            ("", ..) => "Style",
            (name, ..) => name,
        };
        let kind = match new.is_character {
            true => StyleKind::Character,
            false => StyleKind::Paragraph,
        };
        let entry = Entry {
            kind,
            id: style_id(name, &mut self.used_ids),
            name: name.to_owned(),
            base: new.base.filter(|b| *b != new.number),
            next: new.next.filter(|n| *n != new.number && !new.is_character),
            para,
            list,
            chars,
        };
        self.order.push(new.number);
        self.styles.insert(new.number, entry);
    }

    fn entry(&self, number: i32, kind: StyleKind) -> Option<&Entry> {
        self.styles.get(&number).filter(|e| e.kind == kind)
    }

    /// The id and formatting of a paragraph style, or of the one for paragraphs that name none.
    pub fn para_style(&self, number: i32) -> Option<(&Arc<str>, &Para, &Chars)> {
        let entry = self.entry(number, StyleKind::Paragraph);
        let entry = entry.or_else(|| self.entry(0, StyleKind::Paragraph))?;
        Some((&entry.id, &entry.para, &entry.chars))
    }

    pub fn has_list(&self, number: i32) -> bool {
        let entry = self.entry(number, StyleKind::Paragraph);
        entry.is_some_and(|e| e.list.is_some())
    }

    pub fn char_style(&self, number: i32) -> Option<(&Arc<str>, &Chars)> {
        let entry = self.entry(number, StyleKind::Character)?;
        // This one means no style.
        (entry.name != "Default Paragraph Font").then_some((&entry.id, &entry.chars))
    }

    pub fn add_list(&mut self) {
        if self.lists.len() < MAX_LISTS {
            self.lists.push(List::default());
        }
    }

    pub fn name_list(&mut self, id: i32) {
        if !self.lists.is_empty() {
            self.list_ids.insert(id, self.lists.len() - 1);
        }
    }

    pub fn add_level(&mut self, level: ListLevel) {
        if let Some(list) = self.lists.last_mut().filter(|l| l.levels.len() < 9) {
            list.levels.push(level);
        }
    }

    /// A list of the file under the number that paragraphs use for it.
    pub fn add_use(&mut self, number: i32, list: i32, changes: Vec<LevelChange>) {
        if let Some(list) = self.list_ids.get(&list)
            && self.uses.len() < MAX_LISTS
        {
            self.uses.push(ListUse {
                list: *list,
                changes,
            });
            self.use_ids.insert(number, self.uses.len() as u32);
        }
    }

    /// A list that only paragraphs describe.
    pub fn add_own_list(&mut self, list: List) -> Option<u32> {
        if self.uses.len() >= MAX_LISTS {
            return None;
        }
        self.uses.push(ListUse {
            list: self.lists.len(),
            changes: Vec::new(),
        });
        self.lists.push(list);
        Some(self.uses.len() as u32)
    }

    pub fn list_use(&self, number: i32) -> Option<u32> {
        self.use_ids.get(&number).copied()
    }

    fn is_loop(&self, entry: &Entry) -> bool {
        let mut next = entry.base;
        for _ in 0..MAX_CHAIN {
            let Some(base) = next.and_then(|n| self.entry(n, entry.kind)) else {
                return false;
            };
            next = base.base;
        }
        true
    }

    /// The styles for the new document. Each says what differs from the one it is based on.
    pub fn styles(&self) -> Vec<Style> {
        let mut out = Vec::new();
        for number in &self.order {
            let entry = &self.styles[number];
            let of = |n: Option<i32>| self.entry(n?, entry.kind);
            let base = of(entry.base).filter(|_| !self.is_loop(entry));
            let is_character = entry.kind == StyleKind::Character;
            let nothing = (Para::default(), Chars::default());
            let under = match base {
                Some(base) => (&base.para, &base.chars),
                None if is_character => (&nothing.0, &nothing.1),
                None => (&nothing.0, &self.chars),
            };
            let mut para = para_beyond(&entry.para, under.0);
            if let Some((list, level)) = entry.list {
                para.list = self.list_use(list).map(|l| (l, level));
            }
            out.push(Style {
                kind: entry.kind,
                id: entry.id.clone(),
                name: entry.name.clone(),
                based_on: base.map(|b| b.id.clone()),
                next: of(entry.next).map(|n| n.id.clone()),
                is_default: match is_character {
                    true => entry.name == "Default Paragraph Font",
                    false => *number == 0,
                },
                para,
                chars: text_beyond(&entry.chars, under.1, None),
            });
        }
        if self.entry(0, StyleKind::Paragraph).is_none() {
            out.push(Style {
                kind: StyleKind::Paragraph,
                id: "Normal".into(),
                name: "Normal".into(),
                based_on: None,
                next: None,
                is_default: true,
                para: Para::default(),
                chars: Chars::default(),
            });
        }
        out
    }
}

/// A list level while its group is read.
#[derive(Debug, Clone, Default)]
pub struct NewLevel {
    level: ListLevel,
}

impl NewLevel {
    /// Applies a control word. False when it is about the text or paragraph of the level.
    pub fn apply(&mut self, word: &str, number: i32) -> bool {
        let level = &mut self.level;
        match word {
            // The second of each pair is the same for newer readers.
            "levelnfc" | "levelnfcn" => {
                level.format = number_format(u8::try_from(number).unwrap_or(0));
            }
            "leveljc" | "leveljcn" => {
                level.align = match number {
                    1 => "center",
                    2 => "right",
                    _ => "left",
                };
            }
            "levelfollow" => {
                level.follow = match number {
                    1 => "space",
                    2 => "nothing",
                    _ => "tab",
                };
            }
            "levelstartat" => level.start = number,
            "levellegal" => level.legal = number != 0,
            "levelnorestart" => level.restart = (number != 0).then_some(0),
            _ => return false,
        }
        true
    }

    /// Takes the text of the number: its length, then characters, of which the lowest stand for
    /// the numbers of the levels.
    pub fn set_text(&mut self, text: &str) {
        let mut chars = text.chars();
        let length = chars.next().map_or(0, |c| c as usize);
        self.level.text.clear();
        for c in chars.take(length) {
            match c {
                '\0'..='\u{8}' => {
                    self.level.text.push('%');
                    self.level.text.push(char::from(b'1' + c as u8));
                }
                c => self.level.text.push(c),
            }
        }
    }

    pub fn finish(mut self, para: Para, chars: Chars) -> ListLevel {
        self.level.para = Para {
            left: para.left,
            first: para.first,
            tabs: para.tabs,
            ..Para::default()
        };
        self.level.chars = chars;
        self.level
    }
}

/// The numbering that older files put in front of each paragraph.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OldNumber {
    /// 1 to 9 for the level of an outline, or `None` for a list without levels.
    level: Option<u8>,
    format: Option<&'static str>,
    start: Option<i32>,
    hanging: bool,
    indent: i32,
    font: Option<Arc<str>>,
    is_symbol: bool,
    pub before: String,
    pub after: String,
}

impl OldNumber {
    pub fn apply(&mut self, word: &str, value: Option<i32>, tables: &Tables) {
        let number = value.unwrap_or(0);
        match word {
            "pnlvl" => {
                self.level = Some(number.clamp(1, 9) as u8);
                self.format.get_or_insert("decimal");
            }
            "pnlvlblt" => self.format = Some("bullet"),
            "pnlvlbody" => drop(self.format.get_or_insert("decimal")),
            "pnlvlcont" => self.format = None,
            "pndec" => self.format = Some("decimal"),
            "pnucltr" => self.format = Some("upperLetter"),
            "pnlcltr" => self.format = Some("lowerLetter"),
            "pnucrm" => self.format = Some("upperRoman"),
            "pnlcrm" => self.format = Some("lowerRoman"),
            "pnord" => self.format = Some("ordinal"),
            "pnordt" => self.format = Some("ordinalText"),
            "pncard" => self.format = Some("cardinalText"),
            "pnstart" => self.start = Some(number),
            "pnindent" => self.indent = number,
            "pnhang" => self.hanging = true,
            "pnf" => {
                self.font = tables.font_name(number);
                self.is_symbol = tables.font_page(number) == Some(codepage::SYMBOLS);
            }
            _ => {}
        }
    }

    /// The list and the level that a paragraph has in it.
    pub fn list(&self) -> Option<(List, u8)> {
        let format = self.format?;
        let level = self.level.unwrap_or(1) - 1;
        let text = match format {
            "bullet" => {
                let mark = self.before.chars().chain(self.after.chars());
                // Symbol fonts have their characters in the private area of Unicode.
                mark.map(|c| match u32::from(c) {
                    code @ 0x21..=0xff if self.is_symbol => char::from_u32(0xf000 + code),
                    _ => Some(c),
                })
                .map(|c| c.unwrap_or('\u{2022}'))
                .collect()
            }
            _ => format!("{}%{}{}", self.before, level + 1, self.after),
        };
        let chars = Chars {
            fonts: self.font.as_ref().map(Fonts::all).unwrap_or_default(),
            ..Chars::default()
        };
        let one = ListLevel {
            start: self.start.unwrap_or(1),
            format,
            text,
            chars,
            ..ListLevel::default()
        };
        let list = List {
            levels: vec![one; usize::from(level) + 1],
        };
        Some((list, level))
    }

    /// The indent for a paragraph that says none itself.
    pub fn indent(&self) -> Option<(i32, i32)> {
        let by = self.indent.clamp(0, 5000);
        (self.hanging && by > 0).then_some((by, -by))
    }
}

/// The code page for the character set of a font.
pub fn page_of(charset: i32) -> Option<u16> {
    codepage::of_charset(u8::try_from(charset).ok()?)
}
