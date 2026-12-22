//! The style sheet and the font table.

use std::collections::HashSet;
use std::sync::Arc;

use super::super::codepage;
use super::super::wml::{self, Chars, Para, Style, StyleKind};
use super::bytes::{part, u8_at, u16_at, wide_text};
use super::file::{File, Table};
use super::looks::{CharLook, Fonts, Names, ParaLook, apply_chars, apply_para};
use super::old;

/// More styles than Word allows.
const MAX_STYLES: usize = 4096;
/// Styles based on each other past this many are taken for a loop.
const MAX_CHAIN: usize = 32;

/// The names of Word's own styles by the number each has in every language.
const BUILT_IN: [&str; 91] = [
    "Normal",
    "heading 1",
    "heading 2",
    "heading 3",
    "heading 4",
    "heading 5",
    "heading 6",
    "heading 7",
    "heading 8",
    "heading 9",
    "index 1",
    "index 2",
    "index 3",
    "index 4",
    "index 5",
    "index 6",
    "index 7",
    "index 8",
    "index 9",
    "toc 1",
    "toc 2",
    "toc 3",
    "toc 4",
    "toc 5",
    "toc 6",
    "toc 7",
    "toc 8",
    "toc 9",
    "Normal Indent",
    "footnote text",
    "annotation text",
    "header",
    "footer",
    "index heading",
    "caption",
    "table of figures",
    "envelope address",
    "envelope return",
    "footnote reference",
    "annotation reference",
    "line number",
    "page number",
    "endnote reference",
    "endnote text",
    "table of authorities",
    "macro",
    "toa heading",
    "List",
    "List Bullet",
    "List Number",
    "List 2",
    "List 3",
    "List 4",
    "List 5",
    "List Bullet 2",
    "List Bullet 3",
    "List Bullet 4",
    "List Bullet 5",
    "List Number 2",
    "List Number 3",
    "List Number 4",
    "List Number 5",
    "Title",
    "Closing",
    "Signature",
    "Default Paragraph Font",
    "Body Text",
    "Body Text Indent",
    "List Continue",
    "List Continue 2",
    "List Continue 3",
    "List Continue 4",
    "List Continue 5",
    "Message Header",
    "Subtitle",
    "Salutation",
    "Date",
    "Body Text First Indent",
    "Body Text First Indent 2",
    "Note Heading",
    "Body Text 2",
    "Body Text 3",
    "Body Text Indent 2",
    "Body Text Indent 3",
    "Block Text",
    "Hyperlink",
    "FollowedHyperlink",
    "Strong",
    "Emphasis",
    "Document Map",
    "Plain Text",
];

#[derive(Debug)]
struct Entry {
    kind: StyleKind,
    id: Arc<str>,
    name: String,
    base: Option<u16>,
    next: u16,
    para_changes: Vec<u8>,
    char_changes: Vec<u8>,
    /// Read once the styles below it are.
    para: Option<ParaLook>,
    chars: Chars,
    /// On and off settings with those of the styles below it.
    toggles: Chars,
    /// The font and language, which text from before Unicode depends on.
    font: Option<u16>,
    language: Option<u16>,
}

#[derive(Debug, Default)]
pub struct Styles {
    entries: Vec<Option<Entry>>,
    pub fonts: Fonts,
    /// The formatting of text that nothing says more about.
    pub chars: Chars,
}

pub fn read_fonts(file: &File) -> Fonts {
    let data = file.table(Table::Fonts);
    let old = file.is_old();
    // The names start after what else is known about the font.
    let (mut at, end, name_at) = if old {
        (2, usize::from(u16_at(data, 0).unwrap_or(0)), 6)
    } else {
        (4, data.len(), 40)
    };
    let mut list = Vec::new();
    while at < end.min(data.len()) && list.len() < MAX_STYLES {
        let size = usize::from(data[at]) + 1;
        let entry = part(data, at, size);
        let page = u8_at(entry, 4).and_then(codepage::of_charset);
        let name = if old {
            let bytes = entry.get(name_at..).unwrap_or_default();
            let bytes = bytes.split(|b| *b == 0).next().unwrap_or_default();
            codepage::decode(
                bytes,
                page.filter(|p| *p != codepage::SYMBOLS).unwrap_or(1252),
            )
            .into_owned()
        } else {
            let text = wide_text(entry, name_at, size.saturating_sub(name_at) / 2);
            text.split('\0').next().unwrap_or_default().to_owned()
        };
        list.push((name.trim().into(), page));
        at += size;
    }
    Fonts { list }
}

/// A style id made from its name, as Word does.
fn style_id(name: &str, used: &mut HashSet<String>) -> Arc<str> {
    let mut id = String::new();
    for word in name.split(|c: char| !c.is_alphanumeric()) {
        let mut chars = word.chars();
        id.extend(chars.next().into_iter().flat_map(char::to_uppercase));
        id.push_str(chars.as_str());
    }
    if id.is_empty() {
        id.push_str("Style");
    }
    let stem = id.clone();
    let mut number = 1;
    while !used.insert(id.clone()) {
        number += 1;
        id = format!("{stem}{number}");
    }
    id.into()
}

/// The on and off settings of `top`, and those of `under` where it has none.
fn toggles_over(top: &Chars, under: &Chars) -> Chars {
    Chars {
        bold: top.bold.or(under.bold),
        bold_complex: top.bold_complex.or(under.bold_complex),
        italic: top.italic.or(under.italic),
        italic_complex: top.italic_complex.or(under.italic_complex),
        caps: top.caps.or(under.caps),
        small_caps: top.small_caps.or(under.small_caps),
        strike: top.strike.or(under.strike),
        double_strike: top.double_strike.or(under.double_strike),
        outline: top.outline.or(under.outline),
        shadow: top.shadow.or(under.shadow),
        emboss: top.emboss.or(under.emboss),
        imprint: top.imprint.or(under.imprint),
        hidden: top.hidden.or(under.hidden),
        rtl: top.rtl.or(under.rtl),
        ..Chars::default()
    }
}

impl Styles {
    pub fn read(file: &File) -> Self {
        let fonts = read_fonts(file);
        let data = file.table(Table::Styles);
        let header = usize::from(u16_at(data, 0).unwrap_or(0));
        let info = part(data, 2, header);
        let count = usize::from(u16_at(info, 0).unwrap_or(0)).min(MAX_STYLES);
        let base = usize::from(u16_at(info, 2).unwrap_or(0));
        let font = |at| u16_at(info, at).and_then(|i| fonts.name(i));
        let mut out = Self {
            chars: Chars {
                fonts: wml::Fonts {
                    latin: font(12),
                    east_asia: font(14),
                    other: font(16),
                    complex: font(18),
                },
                size: Some(20),
                size_complex: Some(20),
                ..Chars::default()
            },
            fonts,
            entries: Vec::new(),
        };
        let mut used = HashSet::new();
        let mut at = 2 + header;
        for _ in 0..count {
            let Some(size) = u16_at(data, at) else { break };
            let entry = part(data, at + 2, size.into());
            let read = read_entry(entry, base, file.is_old(), &mut used);
            out.entries.push(read);
            at += 2 + usize::from(size);
        }
        out.settle();
        out
    }

    fn entry(&self, index: u16) -> Option<&Entry> {
        self.entries.get(usize::from(index))?.as_ref()
    }

    /// Reads every style after the ones it is based on.
    fn settle(&mut self) {
        for index in 0..self.entries.len() {
            let mut chain = Vec::new();
            let mut next = Some(index as u16);
            while let Some(entry) = next.and_then(|i| self.entry(i)) {
                if entry.para.is_some() || chain.len() >= MAX_CHAIN {
                    break;
                }
                chain.extend(next);
                next = entry.base;
            }
            // A chain that does not end is a loop; its last style stands alone.
            if chain.len() >= MAX_CHAIN
                && let Some(last) = chain.last()
                && let Some(Some(entry)) = self.entries.get_mut(usize::from(*last))
            {
                entry.base = None;
            }
            for index in chain.into_iter().rev() {
                self.settle_one(index);
            }
        }
    }

    fn settle_one(&mut self, index: u16) {
        let Some(entry) = self.entry(index).filter(|e| e.para.is_none()) else {
            return;
        };
        let base = entry.base.and_then(|b| self.entry(b));
        let base = base.filter(|b| b.kind == entry.kind && b.para.is_some());
        let under = base.map(|b| b.toggles.clone()).unwrap_or_default();
        let mut chars = CharLook::default();
        apply_chars(
            &mut chars,
            &entry.char_changes,
            &Names {
                fonts: &self.fonts,
                style: &|_| under.clone(),
                style_id: &|_| None,
            },
        );
        let mut para = ParaLook::default();
        apply_para(&mut para, &entry.para_changes);
        if let Some(under) = base.and_then(|b| b.para.as_ref()) {
            para.list = para.list.or(under.list);
            para.level = para.level.or(under.level);
        } else {
            // Off unless a file says so, while the newer format has it on.
            para.para.widow_control.get_or_insert(false);
        }
        settle_frame(&mut para.para);
        let toggles = toggles_over(&chars.chars, &under);
        let font = chars.font.or_else(|| base?.font);
        let language = chars.language.or_else(|| base?.language);
        if let Some(Some(entry)) = self.entries.get_mut(usize::from(index)) {
            entry.chars = chars.chars;
            entry.toggles = toggles;
            entry.font = font;
            entry.language = language;
            entry.para = Some(para);
        }
    }

    /// The paragraph style with this number, or the one for paragraphs that name none.
    pub fn para_id(&self, index: u16) -> Option<Arc<str>> {
        let is_para = |e: &&Entry| e.kind == StyleKind::Paragraph;
        let entry = self.entry(index).filter(is_para);
        Some(entry.or_else(|| self.entry(0).filter(is_para))?.id.clone())
    }

    fn char_id(&self, index: u16) -> Option<Arc<str>> {
        let entry = self
            .entry(index)
            .filter(|e| e.kind == StyleKind::Character)?;
        // This one means no style.
        (&*entry.id != "DefaultParagraphFont").then(|| entry.id.clone())
    }

    /// The list and level of a paragraph style.
    pub fn list(&self, index: u16) -> (Option<u16>, Option<u8>) {
        let para = self.entry(index).and_then(|e| e.para.as_ref());
        para.map_or((None, None), |p| (p.list, p.level))
    }

    /// Formatting of text in a paragraph of the given style.
    pub fn chars(&self, changes: &[&[u8]], para_style: u16) -> CharLook {
        let mut look = CharLook::default();
        let style = |own: Option<u16>| {
            let toggles = |i| self.entry(i).map(|e| e.toggles.clone()).unwrap_or_default();
            let under = toggles(para_style);
            own.map_or(under.clone(), |own| toggles_over(&toggles(own), &under))
        };
        let names = Names {
            fonts: &self.fonts,
            style: &style,
            style_id: &|index| self.char_id(index),
        };
        for changes in changes {
            apply_chars(&mut look, changes, &names);
        }
        let under = self.entry(para_style);
        look.font = look.font.or_else(|| under?.font);
        look.language = look.language.or_else(|| under?.language);
        look
    }

    /// The styles for the new document. `list` turns a list and level into a use of a list.
    pub fn write(&self, list: &dyn Fn(u16, u8) -> Option<(u32, u8)>) -> Vec<Style> {
        let mut out: Vec<Style> = Vec::new();
        for entry in self.entries.iter().flatten() {
            let mut para = entry.para.clone().unwrap_or_default();
            if let Some(index) = para.list {
                para.para.list = list(index, para.level.unwrap_or(0));
            }
            let id_of = |index: u16| {
                let other = self.entry(index).filter(|e| e.kind == entry.kind)?;
                Some(other.id.clone())
            };
            out.push(Style {
                kind: entry.kind,
                id: entry.id.clone(),
                name: entry.name.clone(),
                based_on: entry.base.and_then(id_of).filter(|b| *b != entry.id),
                next: id_of(entry.next)
                    .filter(|n| entry.kind == StyleKind::Paragraph && *n != entry.id),
                is_default: matches!(&*entry.name, "Normal" | "Default Paragraph Font"),
                para: para.para,
                chars: entry.chars.clone(),
            });
        }
        if !out.iter().any(|s| s.name == "Normal") {
            out.push(Style {
                kind: StyleKind::Paragraph,
                id: "Normal".into(),
                name: "Normal".into(),
                based_on: None,
                next: None,
                is_default: true,
                para: Para {
                    widow_control: Some(false),
                    ..Para::default()
                },
                chars: Chars::default(),
            });
        }
        out
    }
}

/// Settings of a frame that place nothing are no frame.
pub fn settle_frame(para: &mut Para) {
    let places = para.frame.as_ref().is_some_and(|f| {
        f.x.is_some_and(|x| x != Err("left"))
            || f.y.is_some()
            || f.width.is_some()
            || f.height.is_some()
            || f.drop_cap.is_some()
    });
    if !places {
        para.frame = None;
    }
}

fn read_entry(entry: &[u8], base: usize, old: bool, used: &mut HashSet<String>) -> Option<Entry> {
    let built_in = usize::from(u16_at(entry, 0)? & 0x0fff);
    let kind_and_base = u16_at(entry, 2)?;
    let parts_and_next = u16_at(entry, 4)?;
    let kind = match kind_and_base & 0xf {
        1 => StyleKind::Paragraph,
        2 => StyleKind::Character,
        // What table and list styles do is also said by the tables and lists themselves.
        _ => return None,
    };
    let mut at = base.max(6);
    let name = if old {
        let length = usize::from(u8_at(entry, at)?);
        let bytes = part(entry, at + 1, length);
        at += length + 2;
        codepage::decode(bytes, codepage::WESTERN).into_owned()
    } else {
        let length = usize::from(u16_at(entry, at)?);
        let name = wide_text(entry, at + 2, length);
        at += length * 2 + 4;
        name
    };
    // Other names for the style follow a comma.
    let own = name.split(',').next().unwrap_or_default().trim();
    let name = match BUILT_IN.get(built_in) {
        Some(name) => (*name).to_owned(),
        None if own.is_empty() => "Style".into(),
        None => own.to_owned(),
    };
    let mut parts = Vec::new();
    for _ in 0..(parts_and_next & 0xf).min(4) {
        at += at % 2;
        let Some(size) = u16_at(entry, at) else { break };
        parts.push(part(entry, at + 2, size.into()));
        at += 2 + usize::from(size);
    }
    let changes = |data: &[u8]| {
        if old {
            old::translate(data)
        } else {
            data.to_vec()
        }
    };
    let part_at = |index: usize| parts.get(index).copied().unwrap_or_default();
    let (para, chars) = match kind {
        // A paragraph style repeats its own number first.
        StyleKind::Paragraph => (part_at(0).get(2..).unwrap_or_default(), part_at(1)),
        StyleKind::Character => (&[][..], part_at(0)),
    };
    let base = kind_and_base >> 4;
    Some(Entry {
        kind,
        id: style_id(&name, used),
        name,
        base: (base != 0x0fff).then_some(base),
        next: parts_and_next >> 4,
        para_changes: changes(para),
        char_changes: changes(chars),
        para: None,
        chars: Chars::default(),
        toggles: Chars::default(),
        font: None,
        language: None,
    })
}
