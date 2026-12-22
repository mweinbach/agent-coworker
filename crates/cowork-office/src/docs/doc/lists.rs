//! List definitions, and the uses of them that paragraphs name.

use std::collections::HashMap;
use std::sync::Arc;

use super::super::wml::{List, ListLevel, ListUse, number_format};
use super::bytes::{i32_at, part, u8_at, u16_at, u32_at, wide_text};
use super::file::{File, Table};
use super::looks::{ParaLook, apply_para};
use super::styles::Styles;

const MAX_LISTS: usize = 4096;
/// The style number that stands for no style.
const NO_STYLE: u16 = 0x0fff;

#[derive(Debug, Default)]
pub struct Lists {
    pub lists: Vec<List>,
    pub uses: Vec<ListUse>,
}

/// Reads one level and says how long it is.
fn level(data: &[u8], at: usize, styles: &Styles) -> Option<(ListLevel, usize)> {
    const HEAD: usize = 28;
    let start = i32_at(data, at)?;
    let format = u8_at(data, at + 4)?;
    let flags = u8_at(data, at + 5)?;
    let follow = u8_at(data, at + 15)?;
    let chars_size = usize::from(u8_at(data, at + 24)?);
    let para_size = usize::from(u8_at(data, at + 25)?);
    let restart = u8_at(data, at + 26)?;
    let para = part(data, at + HEAD, para_size);
    let chars = part(data, at + HEAD + para_size, chars_size);
    let text_at = at + HEAD + para_size + chars_size;
    let length = usize::from(u16_at(data, text_at)?);
    let mut look = ParaLook::default();
    apply_para(&mut look, para);
    let mut text = String::new();
    for c in wide_text(data, text_at + 2, length.min(255)).chars() {
        match c {
            // The number of a level stands as its index.
            '\0'..='\u{8}' => {
                text.push('%');
                text.push(char::from(b'1' + c as u8));
            }
            c => text.push(c),
        }
    }
    let read = ListLevel {
        start,
        format: number_format(format),
        text,
        follow: match follow {
            1 => "space",
            2 => "nothing",
            _ => "tab",
        },
        align: match flags & 3 {
            1 => "center",
            2 => "right",
            _ => "left",
        },
        legal: flags & 4 != 0,
        restart: (flags & 8 != 0).then_some(restart),
        style: None,
        para: look.para,
        chars: styles.chars(&[chars], NO_STYLE).chars,
    };
    Some((read, text_at + 2 + length * 2 - at))
}

impl Lists {
    pub fn read(file: &File, styles: &Styles) -> Self {
        let mut out = Self::default();
        let mut by_id: HashMap<u32, usize> = HashMap::new();
        let (start, length) = file.place(Table::Lists);
        let data = file.table(Table::Lists);
        let count = usize::from(u16_at(data, 0).unwrap_or(0)).min(MAX_LISTS);
        // The levels of all lists follow the table without counting as part of it.
        let levels = file.table_stream();
        let mut at = start + length;
        for index in 0..count {
            let head = part(data, 2 + index * 28, 28);
            let (Some(id), Some(flags)) = (u32_at(head, 0), u8_at(head, 26)) else {
                break;
            };
            let mut list = List::default();
            for number in 0..if flags & 1 != 0 { 1 } else { 9 } {
                let Some((mut level, size)) = level(levels, at, styles) else {
                    break;
                };
                let style = u16_at(head, 8 + number * 2).filter(|s| *s != NO_STYLE);
                level.style = style.and_then(|s| linked(styles, s));
                list.levels.push(level);
                at += size;
            }
            by_id.insert(id, out.lists.len());
            out.lists.push(list);
        }
        out.read_uses(file.table(Table::ListUses), &by_id, styles);
        out
    }

    fn read_uses(&mut self, data: &[u8], by_id: &HashMap<u32, usize>, styles: &Styles) {
        let count = (u32_at(data, 0).unwrap_or(0) as usize).min(MAX_LISTS);
        let mut at = 4 + count * 16;
        for index in 0..count {
            let head = part(data, 4 + index * 16, 16);
            let (Some(id), Some(changed)) = (u32_at(head, 0), u8_at(head, 12)) else {
                break;
            };
            let Some(list) = by_id.get(&id).copied() else {
                // Paragraphs count uses, so one of a list that is not there keeps its place.
                self.uses.push(ListUse {
                    list: self.lists.len(),
                    changes: Vec::new(),
                });
                self.lists.push(List::default());
                continue;
            };
            let mut changes = Vec::new();
            at += 4;
            for _ in 0..changed {
                let (Some(start), Some(flags)) = (i32_at(data, at), u32_at(data, at + 4)) else {
                    break;
                };
                at += 8;
                let number = (flags & 0xf) as u8;
                let mut look = None;
                if flags & 0x20 != 0 {
                    let Some((level, size)) = level(data, at, styles) else {
                        break;
                    };
                    look = Some(level);
                    at += size;
                }
                changes.push((number, (flags & 0x10 != 0).then_some(start), look));
            }
            self.uses.push(ListUse { list, changes });
        }
    }

    /// The use of a list for a paragraph. List 0 is none.
    pub fn number(&self, index: u16, level: u8) -> Option<(u32, u8)> {
        let known = (1..=self.uses.len()).contains(&usize::from(index));
        Some(if known { (index.into(), level) } else { (0, 0) })
    }
}

/// The style of a level, when it is numbered by a list itself.
fn linked(styles: &Styles, index: u16) -> Option<Arc<str>> {
    styles.list(index).0.filter(|l| *l != 0)?;
    styles.para_id(index)
}
