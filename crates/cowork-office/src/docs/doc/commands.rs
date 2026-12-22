//! What a .doc says about its macros outside of the VBA project: their names, the shortcuts that run
//! them, and the events that the document has code for.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use super::super::wml::Macros;
use super::super::xml::escape;
use super::bytes::{part, u8_at, u16_at, u32_at, wide_text};
use super::file::{File, Table};
use crate::vba;

/// The longest macro name that the format allows.
const MAX_NAME: usize = 255;
/// More than anyone sets, and few enough to write out.
const MAX_MACROS: usize = 10_000;
const MAX_KEYS: usize = 5_000;

const HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
const NAMESPACE: &str = r#"xmlns:wne="http://schemas.microsoft.com/office/word/2006/wordml""#;

/// Document events by their bit, in the order that they are written in.
const EVENTS: [(u32, &str); 13] = [
    (0x0001, "eventDocNew"),
    (0x0002, "eventDocOpen"),
    (0x0004, "eventDocClose"),
    (0x0008, "eventDocSync"),
    (0x0010, "eventDocXmlAfterInsert"),
    (0x0020, "eventDocXmlBeforeDelete"),
    (0x0100, "eventDocContentControlAfterInsert"),
    (0x0200, "eventDocContentControlBeforeDelete"),
    (0x0400, "eventDocContentControlOnExit"),
    (0x0800, "eventDocContentControlOnEnter"),
    (0x1000, "eventDocStoreUpdate"),
    (0x2000, "eventDocContentControlContentUpdate"),
    (0x4000, "eventDocBuildingBlockAfterInsert"),
];

/// Why the macros of a document did not come along whole.
pub const NOTES: [&str; 4] = [
    "The macros are damaged and are left out.",
    "The macros were signed, and the new file is not. Office may ask before it runs them.",
    "Custom toolbars are left out.",
    "Some keyboard shortcuts are left out.",
];

/// The macros of a file, and notes on what is missing.
pub fn macros(bytes: &[u8], file: &File) -> (Option<Macros>, Vec<String>) {
    let project = match vba::extract_project(bytes) {
        Ok(Some(project)) => project,
        Ok(None) => return (None, Vec::new()),
        Err(_) => {
            // Every project has a stream of this name. Without one there is nothing to miss.
            let name: Vec<u8> = "_VBA_PROJECT"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect();
            let had_macros = memchr::memmem::find(bytes, &name).is_some();
            let notes = had_macros.then(|| NOTES[0].to_owned());
            return (None, notes.into_iter().collect());
        }
    };
    let commands = Commands::read(file.table(Table::Commands));
    let missing = [
        (vba::is_signed(bytes), NOTES[1]),
        (commands.has_toolbars, NOTES[2]),
        (commands.has_other_keys, NOTES[3]),
    ];
    let notes = missing.into_iter().filter(|m| m.0);
    let macros = Macros {
        project,
        data: supplement(events(file), &commands),
        keys: commands.keys_xml(),
    };
    (Some(macros), notes.map(|m| m.1.to_owned()).collect())
}

fn events(file: &File) -> u32 {
    // Older versions have shorter settings, and no such events.
    u32_at(file.table(Table::Settings), 434).unwrap_or(0)
}

fn supplement(events: u32, commands: &Commands) -> String {
    let mut out = format!("{HEAD}<wne:vbaSuppData {NAMESPACE}>");
    let on = EVENTS.iter().filter(|(bit, _)| events & bit != 0);
    let on: String = on.map(|(_, name)| format!("<wne:{name}/>")).collect();
    if !on.is_empty() {
        let _ = write!(out, "<wne:docEvents>{on}</wne:docEvents>");
    }
    if !commands.macros.is_empty() {
        out.push_str("<wne:mcds>");
        for name in &commands.macros {
            let _ = write!(
                out,
                r#"<wne:mcd wne:macroName="{}" wne:name="{}" wne:bEncrypt="00" wne:cmg="56"/>"#,
                escape(&name.to_uppercase()),
                escape(name)
            );
        }
        out.push_str("</wne:mcds>");
    }
    out.push_str("</wne:vbaSuppData>");
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Does {
    Macro(String),
    /// A command of Word by its number, and what it is given.
    Command(u16, u16),
    Type(u32),
    Nothing,
}

#[derive(Debug)]
struct Shortcut {
    keys: (u16, Option<u16>),
    does: Does,
}

/// The customized commands of a file.
#[derive(Debug, Default)]
struct Commands {
    macros: Vec<String>,
    shortcuts: Vec<Shortcut>,
    has_toolbars: bool,
    /// Shortcuts for something that is not kept, such as a style.
    has_other_keys: bool,
}

impl Commands {
    /// Reads the table of commands, as far as it makes sense.
    fn read(data: &[u8]) -> Self {
        let mut out = Self::default();
        let (mut names, mut keys, mut macros) = (HashMap::new(), Vec::new(), Vec::new());
        let mut strings = Vec::new();
        // The first byte is the version.
        let mut at = 1;
        while let Some(kind) = u8_at(data, at) {
            at += 1;
            let mut list = |size: usize| {
                let count = u32_at(data, at).unwrap_or(0) as usize;
                let list = part(data, at + 4, count.saturating_mul(size));
                at += 4 + list.len();
                list.chunks_exact(size)
            };
            match kind {
                1 => macros.extend(list(24).map(|m| (u16_at(m, 2), u16_at(m, 4)))),
                // What styles and fonts with a shortcut are called.
                2 => drop(list(4)),
                3 | 4 => keys.extend(list(14)),
                0x10 => {
                    let count = u16_at(data, at + 2).unwrap_or(0);
                    let extra = usize::from(u16_at(data, at + 4).unwrap_or(0));
                    at += 6;
                    for _ in 0..count {
                        let Some((text, end)) = name(data, at) else {
                            break;
                        };
                        strings.push(text);
                        at = end + extra;
                    }
                }
                0x11 => {
                    let count = u16_at(data, at).unwrap_or(0);
                    at += 2;
                    for _ in 0..count {
                        let Some(((text, end), index)) = name(data, at + 2).zip(u16_at(data, at))
                        else {
                            break;
                        };
                        names.insert(index, text);
                        at = end + 2;
                    }
                }
                0x12 => {
                    out.has_toolbars = u16_at(data, at + 9).is_some_and(|count| count > 0);
                    break;
                }
                _ => break,
            }
        }
        let is_name = |name: &&String| {
            let length = name.chars().count();
            (1..=MAX_NAME).contains(&length) && !name.chars().any(char::is_control)
        };
        let mut seen = HashSet::new();
        for (own, shown) in macros.into_iter().take(MAX_MACROS) {
            let upper = own.and_then(|i| names.get(&i)).filter(is_name);
            let shown = shown.and_then(|i| strings.get(usize::from(i)));
            // The names in capitals are the ones that count. The others may have been left behind.
            let same = shown.filter(|s| upper.is_some_and(|u| s.to_uppercase() == *u));
            if let Some(name) = same.or(upper)
                && seen.insert(name.to_uppercase())
            {
                out.macros.push(name.clone());
            }
        }
        for key in keys.into_iter().take(MAX_KEYS) {
            let half = |at| u16_at(key, at).unwrap_or(0);
            let does = match (half(8), half(10) & 7) {
                (0, 1) => Does::Command(half(10) >> 3, half(12)),
                (0, 2) => match names.get(&half(12)).filter(is_name) {
                    Some(name) => Does::Macro(name.clone()),
                    None => continue,
                },
                (0, 7) => continue,
                (1, _) => Does::Type(u32_at(key, 10).unwrap_or(0)),
                (3, _) => Does::Nothing,
                _ => {
                    out.has_other_keys = true;
                    continue;
                }
            };
            // 0xFF stands for no key.
            let is_key = |key: &u16| key & 0xFF != 0xFF && *key != 0;
            if is_key(&half(4)) {
                out.shortcuts.push(Shortcut {
                    keys: (half(4), Some(half(6)).filter(is_key)),
                    does,
                });
            }
        }
        out
    }

    /// The part with the shortcuts, if there are any.
    fn keys_xml(&self) -> Option<String> {
        if self.shortcuts.is_empty() {
            return None;
        }
        let mut out = format!("{HEAD}<wne:tcg {NAMESPACE}><wne:keymaps>");
        for shortcut in &self.shortcuts {
            out.push_str("<wne:keymap");
            if shortcut.does == Does::Nothing {
                out.push_str(r#" wne:mask="1""#);
            }
            let (first, second) = shortcut.keys;
            let _ = write!(out, r#" wne:kcmPrimary="{first:04X}""#);
            if let Some(second) = second {
                let _ = write!(out, r#" wne:kcmSecondary="{second:04X}""#);
            }
            let _ = match &shortcut.does {
                Does::Macro(name) => write!(
                    out,
                    r#"><wne:macro wne:macroName="{}"/></wne:keymap>"#,
                    escape(name)
                ),
                Does::Command(number, value) => write!(
                    out,
                    r#"><wne:fci wne:fciIndex="{number:04X}" wne:swArg="{value:04X}"/></wne:keymap>"#
                ),
                Does::Type(letter) => {
                    write!(out, r#"><wne:wch wne:val="{letter:08X}"/></wne:keymap>"#)
                }
                Does::Nothing => write!(out, "/>"),
            };
        }
        out.push_str("</wne:keymaps></wne:tcg>");
        Some(out)
    }
}

/// A string with its length first, and where it ends.
fn name(data: &[u8], at: usize) -> Option<(String, usize)> {
    let length = usize::from(u16_at(data, at)?);
    let end = at + 2 + length * 2;
    (end <= data.len()).then(|| (wide_text(data, at + 2, length), end))
}
