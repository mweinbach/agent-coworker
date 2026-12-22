//! Conditional formats and data validation of an .xls.

use super::links::Links;
use super::looks::{RawLooks, extend_change, read_old_change};
use super::records::{NEWER_HEADER, Record, read_areas};
use crate::sheets::model::Area;
use crate::sheets::older::book::{Book, Sheet};
use crate::sheets::older::bytes::Bytes;
use crate::sheets::older::formula::{Formulas, Offsets, Tokens, Version};
use crate::sheets::older::looks::{Change, Color};
use crate::sheets::older::rules::{
    Mark, Rule, Validation, color_scale, conditional_formats, data_bar, first_cell, icon_set,
};
use crate::sheets::xml::Element;

/// Ranges with their rules.
struct Group {
    id: u16,
    areas: Vec<Area>,
    rules: Vec<(Rule, Option<Change>)>,
}

#[derive(Default)]
pub struct Rules {
    groups: Vec<Group>,
    validations: Vec<Validation>,
    /// The group that the next rule is for, when it is not the last one.
    target: Option<usize>,
    /// Whether any rule says in which order it applies.
    has_order: bool,
    pub unread: usize,
}

/// What rules need from the rest of the workbook.
pub struct Context<'c> {
    pub looks: &'c RawLooks,
    pub links: &'c Links,
}

impl Context<'_> {
    fn text(&self, tokens: &[u8], cell: (u32, u32)) -> Option<String> {
        let formulas = Formulas {
            version: Version::Xls,
            names: self.links,
        };
        let tokens = Tokens { tokens, extra: &[] };
        formulas.text(tokens, cell, Offsets::Marked)
    }
}

/// The color of a scale, a bar, or a tab.
pub fn read_color(b: &mut Bytes<'_>) -> Option<Color> {
    let (kind, value) = (b.u32()?, b.u32()?);
    Some(Color::of_kind(kind as u16, value, b.f64()?))
}

fn read_change(b: &mut Bytes<'_>, looks: &RawLooks) -> Option<Option<Change>> {
    let size = b.len32()?;
    if size == 0 {
        b.skip(2)?;
        return Some(None);
    }
    let mut b = Bytes(b.take(size)?);
    let mut change = read_old_change(&mut b, looks)?;
    let _ = extend_change(&mut b, &mut change);
    Some(Some(change))
}

impl Rules {
    /// Reads a record when it is about rules.
    pub fn read(&mut self, record: Record<'_>, ctx: &Context<'_>) -> Option<()> {
        let own = match record.kind {
            0x1B0 | 0x879 => {
                let mut b = record.bytes();
                if record.kind == 0x879 {
                    b.skip(NEWER_HEADER)?;
                }
                b.skip(2)?;
                let id = b.u16()? >> 1;
                b.skip(8)?;
                self.groups.push(Group {
                    id,
                    areas: read_areas(&mut b),
                    rules: Vec::new(),
                });
                self.target = None;
                return Some(());
            }
            0x1B1 => self.read_old(record, ctx),
            0x87A => self.read_new(record, ctx),
            0x87B => return self.read_more(record, ctx),
            0x1BE => self.read_validation(record, ctx),
            _ => return None,
        };
        if own.is_none() {
            self.unread += 1;
        }
        own
    }

    fn group(&mut self) -> Option<&mut Group> {
        match self.target {
            Some(target) => self.groups.get_mut(target),
            None => self.groups.last_mut(),
        }
    }

    fn read_old(&mut self, record: Record<'_>, ctx: &Context<'_>) -> Option<()> {
        let group = self.groups.last_mut()?;
        let cell = first_cell(&group.areas);
        // The place of a rule that cannot be read is kept, because later records count them.
        group.rules.push((
            Rule {
                template: 1,
                ..Rule::default()
            },
            None,
        ));
        let place = group.rules.last_mut()?;
        let joined = record.joined();
        let mut b = Bytes(&joined);
        let kind = b.u8()?;
        let operator = b.u8()?.into();
        let sizes = [b.len16()?, b.len16()?];
        let start = b.0.len().checked_sub(sizes[0] + sizes[1])?;
        let mut look = Bytes(&b.0[..start]);
        let change = read_old_change(&mut look, ctx.looks);
        b.skip(start)?;
        let mut formulas = Vec::new();
        for size in sizes.into_iter().filter(|s| *s > 0) {
            formulas.push(ctx.text(b.take(size)?, cell)?);
        }
        let rule = Rule {
            template: u32::from(kind == 2),
            operator,
            stops: true,
            formulas,
            ..Rule::default()
        };
        *place = (rule, change);
        Some(())
    }

    fn read_new(&mut self, record: Record<'_>, ctx: &Context<'_>) -> Option<()> {
        let joined = record.joined();
        let mut b = Bytes(joined.get(NEWER_HEADER..)?);
        let group = self.group()?;
        let cell = first_cell(&group.areas);
        let kind = b.u8()?;
        let operator = b.u8()?.into();
        let sizes = [b.len16()?, b.len16()?];
        let change = read_change(&mut b, ctx.looks)?;
        let mut rule = Rule {
            operator,
            ..Rule::default()
        };
        for size in sizes.into_iter().filter(|s| *s > 0) {
            rule.formulas.push(ctx.text(b.take(size)?, cell)?);
        }
        let size = b.len16()?;
        b.skip(size)?;
        rule.stops = b.u8()? & 2 != 0;
        rule.priority = b.u16()?.into();
        rule.template = b.u16()?.into();
        read_parameters(&mut b, &mut rule)?;
        // The kind decides what follows, whatever the template says.
        rule.template = match kind {
            3 => 2,
            4 => 3,
            6 => 4,
            5 => 5,
            1 => 0,
            _ if rule.template == 0 => 1,
            _ => rule.template,
        };
        rule.visual = match kind {
            3 => Some(read_scale(&mut b, ctx, cell)?),
            4 => Some(read_bar(&mut b, ctx, cell)?),
            6 => Some(read_icons(&mut b, ctx, cell)?),
            _ => None,
        };
        group.rules.push((rule, change));
        self.has_order = true;
        self.target = None;
        Some(())
    }

    /// What Excel 2007 adds to a rule of an older kind, or to the ranges of one.
    fn read_more(&mut self, record: Record<'_>, ctx: &Context<'_>) -> Option<()> {
        let joined = record.joined();
        let mut b = Bytes(joined.get(NEWER_HEADER..)?);
        let is_new = b.u32()? != 0;
        let id = b.u16()?;
        let target = self.groups.iter().position(|g| g.id == id)?;
        if is_new {
            self.target = Some(target);
            return Some(());
        }
        let index = b.len16()?;
        let place = self.groups[target].rules.get_mut(index)?;
        let mut rule = Rule {
            formulas: std::mem::take(&mut place.0.formulas),
            ..Rule::default()
        };
        rule.operator = b.u8()?.into();
        rule.template = b.u8()?.into();
        rule.priority = b.u16()?.into();
        rule.stops = b.u8()? & 2 != 0;
        if b.u8()? != 0
            && let Some(change) = read_change(&mut b, ctx.looks)?
        {
            place.1 = Some(change);
        }
        let _ = read_parameters(&mut b, &mut rule);
        place.0 = rule;
        self.has_order = true;
        Some(())
    }

    fn read_validation(&mut self, record: Record<'_>, ctx: &Context<'_>) -> Option<()> {
        let joined = record.joined();
        let mut b = Bytes(&joined);
        let flags = b.u32()?;
        let mut texts = [(); 4].map(|()| String::new());
        for text in &mut texts {
            *text = b.long_text()?;
            // An empty text is stored as one character with the number zero.
            if text == "\0" {
                text.clear();
            }
        }
        let mut formulas = [(); 2].map(|()| &[][..]);
        for formula in &mut formulas {
            let size = b.len16()?;
            b.skip(2)?;
            *formula = b.take(size)?;
        }
        let areas = read_areas(&mut b);
        let cell = first_cell(&areas);
        let is_list = flags & 0x80 != 0;
        let mut texts_of = Vec::new();
        for tokens in formulas.into_iter().filter(|f| !f.is_empty()) {
            let text = ctx.text(tokens, cell)?;
            texts_of.push(if is_list {
                text.replace('\0', ",")
            } else {
                text
            });
        }
        let [prompt_title, error_title, prompt, error] = texts;
        self.validations.push(Validation {
            flags,
            prompt_title,
            prompt,
            error_title,
            error,
            formulas: texts_of,
            areas,
        });
        Some(())
    }

    /// Adds everything to the sheet.
    pub fn write(self, sheet: &mut Sheet, book: &mut Book) {
        let mut next = 1;
        for group in self.groups {
            let rules: Vec<Rule> = group
                .rules
                .into_iter()
                .filter(|(rule, _)| rule.is_whole())
                .map(|(mut rule, change)| {
                    rule.change = change.and_then(|c| book.looks.add_change(c));
                    if !self.has_order {
                        rule.priority = next;
                        next += 1;
                    }
                    rule
                })
                .collect();
            if let Some(formats) = conditional_formats(&group.areas, &rules) {
                sheet.add(formats);
            }
        }
        let mut list = Element::new("dataValidations");
        for validation in self.validations.iter().filter(|v| !v.areas.is_empty()) {
            list.push(validation.element());
        }
        sheet.add_list(list, true);
    }
}

fn read_parameters(b: &mut Bytes<'_>, rule: &mut Rule) -> Option<()> {
    let size = b.u8()?;
    let mut b = Bytes(b.take(size.into())?);
    if rule.template == 5 {
        let flags = b.u8()?;
        rule.is_top = flags & 1 != 0;
        rule.is_percent = flags & 2 != 0;
    }
    rule.parameter = b.u16()?.into();
    Some(())
}

fn read_mark(b: &mut Bytes<'_>, ctx: &Context<'_>, cell: (u32, u32)) -> Option<Mark> {
    let kind = b.u8()?.into();
    let size = b.len16()?;
    let formula = if size > 0 {
        Some(ctx.text(b.take(size)?, cell)?)
    } else {
        None
    };
    let number = if formula.is_none() && !matches!(kind, 2 | 3) {
        b.f64()?
    } else {
        0.0
    };
    Some(Mark {
        kind,
        number,
        formula,
        includes_equal: true,
    })
}

fn read_scale(b: &mut Bytes<'_>, ctx: &Context<'_>, cell: (u32, u32)) -> Option<Element> {
    b.skip(3)?;
    let (marks, colors) = (b.u8()?.min(3), b.u8()?.min(3));
    b.skip(1)?;
    let mut list = Vec::new();
    for _ in 0..marks {
        list.push(read_mark(b, ctx, cell)?);
        b.skip(8)?;
    }
    let mut tones = Vec::new();
    for _ in 0..colors {
        b.skip(8)?;
        tones.push(read_color(b)?);
    }
    (list.len() >= 2 && list.len() == tones.len()).then(|| color_scale(&list, &tones))
}

fn read_bar(b: &mut Bytes<'_>, ctx: &Context<'_>, cell: (u32, u32)) -> Option<Element> {
    b.skip(3)?;
    let flags = b.u8()?;
    let lengths = (b.u8()?, b.u8()?);
    let color = read_color(b)?;
    let marks = [read_mark(b, ctx, cell)?, read_mark(b, ctx, cell)?];
    Some(data_bar(&marks, color, lengths, flags & 2 != 0))
}

fn read_icons(b: &mut Bytes<'_>, ctx: &Context<'_>, cell: (u32, u32)) -> Option<Element> {
    b.skip(3)?;
    let (count, set) = (b.u8()?.min(5), b.u8()?);
    let flags = b.u8()?;
    let mut marks = Vec::new();
    for _ in 0..count {
        let mut mark = read_mark(b, ctx, cell)?;
        mark.includes_equal = b.u8()? != 0;
        b.skip(4)?;
        marks.push(mark);
    }
    icon_set(set.into(), &marks, flags & 1 == 0, flags & 4 != 0)
}
