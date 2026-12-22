//! Conditional formats and data validation of an .xlsb.

use super::newer::{BarLook, bar_extension};
use super::records::{Newer, Record, maybe_text, read_areas, read_formula};
use crate::sheets::model::Area;
use crate::sheets::older::book::{Book, Sheet};
use crate::sheets::older::bytes::Bytes;
use crate::sheets::older::formula::{Formulas, Offsets, Tokens, Version};
use crate::sheets::older::looks::Color;
use crate::sheets::older::names::Links;
use crate::sheets::older::rules::{
    Mark, Rule, Validation, color_scale, conditional_formats, data_bar, first_cell, icon_set,
};
use crate::sheets::xml::Element;

/// The numbers that newer kinds of icons start from.
const NEWER_ICONS: u32 = 17;

/// A rule while its records are read.
#[derive(Default)]
struct Open {
    rule: Rule,
    /// Three for colors, four for a bar, and six for icons.
    kind: u32,
    marks: Vec<Mark>,
    colors: Vec<Color>,
    lengths: (u8, u8),
    shows_value: bool,
    is_reversed: bool,
    set: u32,
    /// What Excel 2010 and later add to a bar.
    bar: Option<BarLook>,
}

pub struct Rules<'g> {
    links: &'g Links,
    /// Where the changes start that newer versions have in a list of their own.
    newer_changes: usize,
    groups: Vec<(Vec<Area>, Vec<Rule>)>,
    open: Option<Open>,
    validations: Vec<Validation>,
    /// Newer looks of bars, with their ranges.
    bars: Vec<(Vec<Area>, BarLook)>,
    unread: usize,
    has_other_icons: bool,
}

impl<'g> Rules<'g> {
    pub fn new(links: &'g Links, newer_changes: usize) -> Self {
        Self {
            links,
            newer_changes,
            groups: Vec::new(),
            open: None,
            validations: Vec::new(),
            bars: Vec::new(),
            unread: 0,
            has_other_icons: false,
        }
    }

    fn text(&self, tokens: Tokens<'_>) -> Option<String> {
        let cell = self.groups.last().map_or((0, 0), |g| first_cell(&g.0));
        self.text_for(tokens, cell)
    }

    fn text_for(&self, tokens: Tokens<'_>, cell: (u32, u32)) -> Option<String> {
        let formulas = Formulas {
            version: Version::Xlsb,
            names: self.links,
        };
        formulas.text(tokens, cell, Offsets::Marked)
    }

    /// Reads a record when it is about rules.
    pub fn read(&mut self, record: Record<'_>) -> Option<()> {
        let mut b = record.bytes();
        match record.kind {
            461 => {
                b.skip(8)?;
                self.groups.push((read_areas(&mut b)?, Vec::new()));
            }
            1046 => {
                let newer = Newer::read(&mut b)?;
                self.groups.push((newer.areas, Vec::new()));
            }
            463 | 1048 => {
                self.open = self.read_rule(&mut b, record.kind == 1048);
                self.unread += usize::from(self.open.is_none());
            }
            464 | 1049 => self.close(),
            465 | 1052 => {
                skip_newer(&mut b, record.kind)?;
                let set = b.u32()?;
                let flags = b.u16()?;
                let open = self.open.as_mut()?;
                open.set = set;
                open.shows_value = flags & 2 == 0;
                open.is_reversed = flags & 4 != 0;
            }
            467 | 1051 => {
                skip_newer(&mut b, record.kind)?;
                let open = self.open.as_mut()?;
                open.lengths = (b.u8()?, b.u8()?);
                open.shows_value = b.u8()? != 0;
                if record.kind == 1051 {
                    let (direction, axis) = (b.u8()?, b.u8()?);
                    open.bar = Some(BarLook::new(direction, axis, b.u8()?));
                }
            }
            471 | 1050 => {
                let mark = self.read_mark(&mut b, record.kind == 1050);
                self.open.as_mut()?.marks.push(mark?);
            }
            564 | 1055 => {
                skip_newer(&mut b, record.kind)?;
                let color = Color::read(&mut b)?;
                self.open.as_mut()?.colors.push(color);
            }
            1146 => {
                b.skip(4)?;
                self.open.as_mut()?.rule.id = Some(read_id(&mut b)?);
            }
            64 | 1053 => {
                let own = self.read_validation(&mut b, record.kind == 1053);
                self.unread += usize::from(own.is_none());
                self.validations.extend(own);
            }
            _ => {}
        }
        Some(())
    }

    fn read_rule(&self, b: &mut Bytes<'_>, is_newer: bool) -> Option<Open> {
        let newer = if is_newer {
            Newer::read(b)?
        } else {
            Newer::default()
        };
        let kind = b.u32()?;
        let template = b.u32()?;
        let change = b.u32()?;
        let priority = b.i32()?;
        let parameter = b.u32()?;
        b.skip(8)?;
        let flags = b.u16()?;
        let on = |bit: u16| flags >> bit & 1 != 0;
        let sizes = [b.u32()?, b.u32()?, b.u32()?];
        let mut id = None;
        if is_newer {
            b.skip(4)?;
            id = Some(read_id(b)?);
            b.skip(4)?;
        }
        let own_text = maybe_text(b)?;
        let mut formulas = Vec::new();
        if is_newer {
            for tokens in newer.formulas {
                formulas.push(self.text(tokens)?);
            }
        } else {
            for _ in sizes.iter().filter(|s| **s > 0) {
                formulas.push(self.text(read_formula(b)?)?);
            }
        }
        let has_look = !matches!(kind, 3 | 4 | 6) && change != u32::MAX;
        let base = if is_newer { self.newer_changes } else { 0 };
        Some(Open {
            rule: Rule {
                // The kind decides, whatever the template says.
                template: match kind {
                    1 => 0,
                    3 => 2,
                    4 => 3,
                    5 => 5,
                    6 => 4,
                    _ if template == 0 => 1,
                    _ => template,
                },
                operator: parameter,
                priority,
                stops: on(1),
                parameter,
                is_top: !on(3),
                is_percent: on(4),
                formulas,
                text: own_text,
                change: has_look.then_some(base + change as usize),
                visual: None,
                // Only bars have more to say in a place of its own.
                id: id.filter(|_| kind == 4),
            },
            kind,
            ..Open::default()
        })
    }

    fn read_mark(&self, b: &mut Bytes<'_>, is_newer: bool) -> Option<Mark> {
        let newer = if is_newer {
            Newer::read(b)?
        } else {
            Newer::default()
        };
        let kind = b.u32()?;
        let number = b.f64()?;
        let (_, includes_equal) = (b.u32()?, b.u32()? != 0);
        let size = b.u32()?;
        let formula = match newer.formulas.first() {
            Some(tokens) => Some(self.text(*tokens)?),
            None if size > 0 && !is_newer => Some(self.text(read_formula(b)?)?),
            None => None,
        };
        Some(Mark {
            kind,
            number: if number.is_finite() { number } else { 0.0 },
            // The lowest and the highest value need none.
            formula: formula.filter(|_| !matches!(kind, 2 | 3 | 8 | 9)),
            includes_equal,
        })
    }

    /// Ends a rule, which has all of its parts now.
    fn close(&mut self) {
        let Some(mut open) = self.open.take() else {
            return;
        };
        let Some((areas, rules)) = self.groups.last_mut() else {
            return;
        };
        let bar = open.bar.take();
        open.rule.visual = match open.kind {
            3 if open.marks.len() >= 2 && open.marks.len() == open.colors.len() => {
                Some(color_scale(&open.marks, &open.colors))
            }
            4 => match (<[Mark; 2]>::try_from(std::mem::take(&mut open.marks)), bar) {
                // It can add to a rule of the older kind, or be all there is.
                (Ok(marks), Some(mut bar)) => {
                    let is_whole = open.rule.priority >= 0;
                    let id = open.rule.id.clone().unwrap_or_default();
                    bar.id = id;
                    let colors = &open.colors;
                    bar.finish(marks, open.lengths, open.shows_value, colors, is_whole);
                    let visual = bar.usual();
                    self.bars.push((areas.clone(), bar));
                    if !is_whole {
                        return;
                    }
                    visual
                }
                (Ok(marks), None) => open
                    .colors
                    .first()
                    .map(|c| data_bar(&marks, *c, open.lengths, open.shows_value)),
                _ => None,
            },
            6 => {
                // Icons that Excel 2007 does not have become the usual ones with as many parts.
                let set = match open.set {
                    set if set < NEWER_ICONS => set,
                    _ => {
                        self.has_other_icons = true;
                        match open.marks.len() {
                            5 => 16,
                            4 => 12,
                            _ => 3,
                        }
                    }
                };
                icon_set(set, &open.marks, open.shows_value, open.is_reversed)
            }
            _ => None,
        };
        rules.push(open.rule);
    }

    fn read_validation(&self, b: &mut Bytes<'_>, is_newer: bool) -> Option<Validation> {
        let newer = if is_newer {
            Newer::read(b)?
        } else {
            Newer::default()
        };
        let flags = b.u32()?;
        let areas = if is_newer {
            newer.areas
        } else {
            read_areas(b)?
        };
        let mut texts = [(); 4].map(|()| String::new());
        for text in &mut texts {
            *text = maybe_text(b)?.unwrap_or_default();
        }
        let cell = first_cell(&areas);
        let tokens = if is_newer {
            newer.formulas
        } else {
            vec![read_formula(b)?, read_formula(b)?]
        };
        let mut formulas = Vec::new();
        for tokens in tokens.into_iter().filter(|t| !t.tokens.is_empty()) {
            formulas.push(self.text_for(tokens, cell)?);
        }
        let [error_title, error, prompt_title, prompt] = texts;
        Some(Validation {
            // Newer versions have flags where the others have none.
            flags: flags & 0xFF_FFFF,
            prompt_title,
            prompt,
            error_title,
            error,
            formulas,
            areas,
        })
    }

    /// Adds everything to the sheet, and returns what goes to its extensions.
    pub fn write(self, sheet: &mut Sheet, book: &mut Book) -> Option<Element> {
        for (areas, rules) in self.groups {
            let rules: Vec<Rule> = rules.into_iter().filter(Rule::is_whole).collect();
            if let Some(formats) = conditional_formats(&areas, &rules) {
                sheet.add(formats);
            }
        }
        let mut list = Element::new("dataValidations");
        for validation in self.validations.iter().filter(|v| !v.areas.is_empty()) {
            list.push(validation.element());
        }
        sheet.add_list(list, true);
        if self.has_other_icons {
            book.note("Some icons in cells are now other ones, because an ordinary workbook of this kind does not have them.");
        }
        if self.unread > 0 {
            book.note("Some rules for cells could not be read and are left out.");
        }
        bar_extension(&self.bars)
    }
}

fn skip_newer(b: &mut Bytes<'_>, kind: u16) -> Option<()> {
    if kind >= 1024 { b.skip(4) } else { Some(()) }
}

/// An identifier, as text in braces.
fn read_id(b: &mut Bytes<'_>) -> Option<String> {
    let id = uuid::Uuid::from_bytes_le(*b.take(16)?.first_chunk()?);
    Some(id.braced().to_string().to_uppercase())
}
