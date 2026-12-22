//! Sections: page size, margins, columns, and which headers they have.

use super::super::wml::{Edges, Section, number_format};
use super::bytes::{Plc, i16_at, part, u8_at, u16_at, u32_at};
use super::file::{File, Table};
use super::looks::{long_border, short_border};
use super::old;
use super::sprm::{self, Sprm};

const MAX_SECTIONS: usize = 10_000;

#[derive(Debug, Default)]
pub struct Setup {
    /// Where the section ends in the body.
    pub end: usize,
    pub page: Section,
    /// Which headers and footers the file has for it, for versions that store only those.
    pub bands: u8,
}

pub fn read(file: &File) -> Vec<Setup> {
    let list = Plc::new(file.table(Table::Sections), 12);
    let mut out: Vec<Setup> = Vec::new();
    for index in 0..list.len().min(MAX_SECTIONS) {
        let range = list.range(index);
        // Sections that end before the one above belong to a damaged list.
        if range.end <= out.last().map_or(0, |s| s.end) {
            continue;
        }
        let place = u32_at(list.data(index), 2).unwrap_or(u32::MAX);
        let mut setup = Setup {
            end: range.end,
            ..Setup::default()
        };
        if place != u32::MAX {
            let at = place as usize;
            let size = u16_at(&file.main, at).unwrap_or(0).into();
            let changes = part(&file.main, at + 2, size);
            if file.is_old() {
                apply(&mut setup, &old::translate(changes));
            } else {
                apply(&mut setup, changes);
            }
        }
        out.push(setup);
    }
    out
}

fn apply(setup: &mut Setup, changes: &[u8]) {
    let section = &mut setup.page;
    let mut restart = false;
    let mut start = 0;
    let mut lines = (0_u16, 1_u16, 0_i32, "newPage");
    let mut widths: Vec<(i32, i32)> = Vec::new();
    let mut even = true;
    let mut grid = (0, 0);
    for change in sprm::read(changes) {
        let number = change.number();
        let positive = i32::from(change.word());
        let on = change.on();
        match change.code {
            0xf203 | 0xf204 => {
                let index = usize::from(change.byte());
                let size = i16_at(change.value, 1).unwrap_or(0).into();
                if index < 45 {
                    if widths.len() <= index {
                        widths.resize(index + 1, (0, 0));
                    }
                    if change.code == 0xf203 {
                        widths[index].0 = size;
                    } else {
                        widths[index].1 = size;
                    }
                }
            }
            0x3014 => setup.bands = change.byte(),
            0x3005 => even = on,
            0x3009 => {
                section.start = match change.byte() {
                    0 => "continuous",
                    1 => "nextColumn",
                    3 => "evenPage",
                    4 => "oddPage",
                    _ => "nextPage",
                };
            }
            0x300a => section.title_page = on,
            0x500b => section.columns = change.word().saturating_add(1).min(45),
            0x900c => section.column_gap = number,
            0x3019 => section.column_line = on,
            0x300e => section.page_format = Some(number_format(change.byte())),
            0x3011 => restart = on,
            0x501c => start = u32::from(change.word()),
            0x7044 => start = u32_at(change.value, 0).unwrap_or(0),
            0x3013 => {
                lines.3 = match change.byte() {
                    1 => "newSection",
                    2 => "continuous",
                    _ => "newPage",
                };
            }
            0x5015 => lines.0 = change.word(),
            0x9016 => lines.2 = number,
            0x501b => lines.1 = change.word().saturating_add(1),
            0xb017 => section.header = positive,
            0xb018 => section.footer = positive,
            0x301a => {
                section.vertical = match change.byte() {
                    1 => Some("center"),
                    2 => Some("both"),
                    3 => Some("bottom"),
                    _ => None,
                };
            }
            0x301d => section.landscape = change.byte() == 2,
            0xb01f => section.width = positive,
            0xb020 => section.height = positive,
            0x9023 => section.margins[0] = number,
            0xb021 => section.margins[1] = positive,
            0x9024 => section.margins[2] = number,
            0xb022 => section.margins[3] = positive,
            0xb025 => section.gutter = positive,
            0x3228 => section.rtl = on,
            0x702b..=0x702e => {
                let border = short_border(change.value);
                *side(&mut section.borders, change.code - 0x702b) = border;
            }
            0xd234..=0xd237 => {
                let border = long_border(change.value);
                *side(&mut section.borders, change.code - 0xd234) = border;
            }
            0x522f => {
                section.borders_on = match change.word() & 7 {
                    1 => "firstPage",
                    2 => "notFirstPage",
                    _ => "allPages",
                };
                section.borders_from_page = (change.word() >> 5) & 7 == 1;
            }
            0x9031 => grid.1 = number,
            0x5032 => grid.0 = change.word(),
            0x5040 => section.footnote_format = note_format(change),
            0x5042 => section.endnote_format = note_format(change),
            _ => {}
        }
    }
    section.page_start = restart.then_some(start);
    if lines.0 > 0 {
        section.line_numbers = Some(lines);
    }
    if !even {
        section.uneven = widths;
    }
    let kind = match grid.0 {
        1 => Some("linesAndChars"),
        2 => Some("lines"),
        3 => Some("snapToChars"),
        _ => None,
    };
    section.grid = kind.filter(|_| grid.1 > 0).map(|kind| (kind, grid.1));
}

fn note_format(change: Sprm<'_>) -> Option<&'static str> {
    u8_at(change.value, 0).map(number_format)
}

fn side(edges: &mut Edges, index: u16) -> &mut Option<super::super::wml::Border> {
    match index {
        0 => &mut edges.top,
        1 => &mut edges.left,
        2 => &mut edges.bottom,
        _ => &mut edges.right,
    }
}
