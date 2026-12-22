//! What a cell has besides its value: formulas that fill areas, the cells before and after it, its
//! letters, and the look that people see.

use std::collections::BTreeSet;
use std::sync::Arc;

use serde_json::json;

use super::super::book::Written;
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::super::{r1c1, value};
use super::looks::{fill_value, font_value};
use super::range::is_equal;
use super::{By, Range, Thing, no_member, object};
use crate::sheets::formula::cells_used;
use crate::sheets::formula::token::{Tok, tokenize};
use crate::sheets::looks::{Looks, SheetFacts};
use crate::sheets::model::{self, Area, Font, RichRun};

/// Letters by the first one, counted from one, and their number.
pub type Span = (u32, u32);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CellPart {
    Letters(Span),
    LettersFont(Span),
    /// What the cell looks like with its conditional formats.
    Shown,
    ShownFont,
    ShownFill,
    /// The marks for likely mistakes, which are not drawn here.
    Errors,
    Error,
}

impl CellPart {
    pub fn type_name(self) -> &'static str {
        match self {
            Self::Letters(_) => "Characters",
            Self::LettersFont(_) | Self::ShownFont => "Font",
            Self::Shown => "DisplayFormat",
            Self::ShownFill => "Interior",
            Self::Errors => "Errors",
            Self::Error => "Error",
        }
    }
}

/// The facts behind the looks of a sheet, for as long as no cell changes.
pub type KnownLooks = ((usize, u64), u32, Arc<SheetFacts>);

fn part(range: &Range, part: CellPart) -> Res {
    object(Thing::CellPart(range.clone(), part))
}

fn nothing() -> Box<Fault> {
    Fault::excel("No cells were found.")
}

/// Whether a formula has references in the form R1C1. Macros may write arrays either way.
fn is_r1c1(formula: &str) -> bool {
    let upper = formula.to_ascii_uppercase();
    if upper.contains("R[") || upper.contains("C[") {
        return true;
    }
    let names_cells = |tokens: Vec<crate::sheets::formula::token::Token>| {
        tokens.iter().any(|t| matches!(t.tok, Tok::Reference(..)))
    };
    !tokenize(formula).is_ok_and(names_cells)
}

impl Machine<'_> {
    /// Members about formulas that fill several cells.
    pub(super) fn array_get(&mut self, range: &Range, name: &str) -> Res {
        let area = range.first()?;
        let found = self.excel.book.array_at(range.sheet, area.top, area.left)?;
        let fixed = found.filter(|f| !f.1).map(|f| f.0);
        let spilled = found.filter(|f| f.1).map(|f| f.0);
        match name {
            "hasarray" | "hasspill" => {
                let own = if name == "hasarray" { fixed } else { spilled };
                Ok(match own {
                    Some(own) if !own.covers(area) => Value::Null,
                    own => Value::Bool(own.is_some()),
                })
            }
            "currentarray" => {
                let own = fixed.ok_or_else(nothing)?;
                Ok(self.excel.cells(range.sheet, own))
            }
            "spillingtorange" => match spilled {
                Some(own) if (own.top, own.left) == (area.top, area.left) => {
                    Ok(self.excel.cells(range.sheet, own))
                }
                _ => Err(nothing()),
            },
            _ => {
                let own = spilled.ok_or_else(nothing)?;
                let first = Area::cell(own.top, own.left);
                Ok(self.excel.cells(range.sheet, first))
            }
        }
    }

    /// Writes one formula that fills a range.
    pub(super) fn put_array(&mut self, range: &Range, value: &Value) -> Res<()> {
        let area = range.first()?;
        let text = self.text(value)?;
        let Some(formula) = text.strip_prefix('=').filter(|f| !f.is_empty()) else {
            return self.range_put(range, "value", &Args::default(), value.clone());
        };
        let formula = if is_r1c1(formula) {
            r1c1::to_a1(formula, area.top, area.left)
        } else {
            formula.to_owned()
        };
        let name = self.excel.book.name(range.sheet, area)?;
        self.excel.book.apply(json!({
            "op": "set", "range": name, "value": format!("={formula}"), "array": true,
        }))
    }

    /// The cells that a range is calculated from, or those calculated from it, on the same sheet.
    pub(super) fn related(&mut self, range: &Range, name: &str) -> Res {
        let id = range.sheet;
        self.excel.book.calculate();
        let index = self.excel.book.index(id)?;
        let model = &self.excel.book.model;
        let sheet = &model.sheets[index];
        let mut formulas = Vec::new();
        for (row, data) in sheet.rows.iter() {
            for (col, cell) in data.cells.iter() {
                if let Some(formula) = &cell.formula {
                    let uses = cells_used(model, (index, row, *col), formula);
                    let uses = uses.into_iter().filter(|u| u.0 == index).map(|u| u.1);
                    let own = cell.array().unwrap_or(Area::cell(row, *col));
                    formulas.push((own, uses.collect::<Vec<Area>>()));
                }
            }
        }
        let is_before = name.ends_with("precedents");
        let is_direct = name.starts_with("direct");
        let mut frontier = range.all()?;
        let mut found: Vec<Area> = Vec::new();
        let mut left: BTreeSet<usize> = (0..formulas.len()).collect();
        while !frontier.is_empty() {
            self.charge_steps(left.len() * frontier.len() / 4 + 1)?;
            let mut next = Vec::new();
            left.retain(|at| {
                let (own, uses) = &formulas[*at];
                let touches = |areas: &[Area]| {
                    let mut all = frontier.iter();
                    all.any(|f| areas.iter().any(|a| a.intersect(*f).is_some()))
                };
                let is_hit = if is_before {
                    touches(std::slice::from_ref(own))
                } else {
                    touches(uses)
                };
                if is_hit {
                    if is_before {
                        next.extend(uses.iter().copied());
                    } else {
                        next.push(*own);
                    }
                }
                !is_hit
            });
            for area in &next {
                if !found.iter().any(|f| f.covers(*area)) {
                    found.retain(|f| !area.covers(*f));
                    found.push(*area);
                }
            }
            frontier = if is_direct { Vec::new() } else { next };
        }
        if found.is_empty() {
            return Err(nothing());
        }
        found.sort_by_key(|a| (a.top, a.left));
        Ok(self.excel.range(id, joined(found), By::Cells))
    }

    pub(super) fn letters_of(&mut self, range: &Range, args: &Args) -> Res {
        let [start, length] = args.bind(["start", "length"])?;
        let start = self.long(&start, 1)?.max(1) as u32;
        let length = self.long(&length, i32::MAX)?.max(0) as u32;
        part(range, CellPart::Letters((start, length)))
    }

    /// The text of a cell in parts with one look each.
    fn cell_runs(&mut self, range: &Range) -> Res<Vec<RichRun>> {
        let area = range.first()?;
        self.excel.book.cell(range.sheet, area.top, area.left)?;
        let book = &self.excel.book;
        let sheet = book.sheet(range.sheet)?;
        let Some(cell) = sheet.cell(area.top, area.left) else {
            return Ok(Vec::new());
        };
        if !cell.rich().is_empty() {
            return Ok(cell.rich().to_vec());
        }
        let text = match &cell.value {
            model::Value::Text(text) => text.to_string(),
            _ => book.model.shown(cell).text,
        };
        Ok(vec![RichRun { text, font: None }])
    }

    pub(super) fn cell_part_get(
        &mut self,
        range: &Range,
        own: CellPart,
        name: &str,
        args: &Args,
    ) -> Res {
        match (own, name) {
            (_, "parent") => object(Thing::Range(range.clone())),
            (CellPart::Letters((start, length)), _) => {
                let runs = self.cell_runs(range)?;
                let text: String = runs.iter().map(|r| r.text.as_str()).collect();
                let inside = text.chars().skip(start as usize - 1).take(length as usize);
                match name {
                    "" | "text" | "caption" => Ok(inside.collect::<String>().into()),
                    "count" => Ok(Value::Long(inside.count() as i32)),
                    "font" => part(range, CellPart::LettersFont((start, length))),
                    "delete" => self.replace_letters(range, (start, length), ""),
                    "insert" => {
                        let [text] = args.bind(["string"])?;
                        let text = self.text(&text)?;
                        self.replace_letters(range, (start, length), &text)
                    }
                    _ => no_member(),
                }
            }
            (CellPart::LettersFont((start, length)), _) => {
                let area = range.first()?;
                let book = &self.excel.book;
                let style = book.sheet(range.sheet)?.style_at(area.top, area.left);
                let base = book.model.style(style).font.clone();
                let (first, last) = (start - 1, (start - 1).saturating_add(length));
                let mut at = 0;
                let mut found: Option<Value> = None;
                for run in self.cell_runs(range)? {
                    let end = at + run.text.chars().count() as u32;
                    if end > first && at < last {
                        let font = run.font.as_ref().unwrap_or(&base);
                        let own = font_value(font, name).map_or_else(no_member, Ok)?;
                        if found.as_ref().is_some_and(|f| !is_equal(f, &own)) {
                            return Ok(Value::Null);
                        }
                        found = Some(own);
                    }
                    at = end;
                }
                let base = || font_value(&base, name).map_or_else(no_member, Ok);
                found.map_or_else(base, Ok)
            }
            (CellPart::Shown, "font") => part(range, CellPart::ShownFont),
            (CellPart::Shown, "interior") => part(range, CellPart::ShownFill),
            // Conditional formats change nothing else here.
            (CellPart::Shown, _) => self.range_get(range, name, args),
            (CellPart::ShownFont | CellPart::ShownFill, _) => {
                let style = self.shown_style(range)?;
                let value = if own == CellPart::ShownFont {
                    font_value(&style.font, name)
                } else {
                    fill_value(style.fill.as_ref(), name)
                };
                value.map_or_else(no_member, Ok)
            }
            (CellPart::Errors, "" | "item") => {
                args.all();
                part(range, CellPart::Error)
            }
            (CellPart::Error, "ignore" | "value") => Ok(Value::Bool(false)),
            _ => no_member(),
        }
    }

    pub(super) fn cell_part_put(
        &mut self,
        range: &Range,
        own: CellPart,
        name: &str,
        value: Value,
    ) -> Res<()> {
        match own {
            CellPart::Letters(span) if matches!(name, "" | "text" | "caption") => {
                let text = self.text(&value)?;
                self.replace_letters(range, span, &text).map(|_| ())
            }
            CellPart::LettersFont(span) => {
                let look = self.font_look(name, value)?;
                if look.is_empty() {
                    return Ok(());
                }
                self.look_letters(range, span, look)
            }
            CellPart::Error if name == "ignore" => self.truth(&value, false).map(|_| ()),
            _ => no_member(),
        }
    }

    fn look_letters(
        &mut self,
        range: &Range,
        (start, length): Span,
        mut look: serde_json::Map<String, serde_json::Value>,
    ) -> Res<()> {
        let area = range.first()?;
        let first = Area::cell(area.top, area.left);
        let cell = self.excel.book.cell(range.sheet, first.top, first.left)?;
        let is_text =
            cell.is_some_and(|c| c.formula.is_none() && matches!(c.value, model::Value::Text(_)));
        let count = self.cell_runs(range)?;
        let count: usize = count.iter().map(|r| r.text.chars().count()).sum();
        let is_all = start == 1 && length as usize >= count;
        if is_all || !is_text {
            // Numbers and results have one look for all of their letters.
            let first = self.excel.new_range(range.sheet, vec![first], By::Cells);
            for (key, value) in look {
                self.look(&first, &key, value)?;
            }
            return Ok(());
        }
        if start as usize > count || length == 0 {
            return Ok(());
        }
        look.insert("op".into(), "format_text".into());
        let name = self.excel.book.name(range.sheet, first)?;
        look.insert("range".into(), name.into());
        look.insert("start".into(), start.into());
        look.insert("length".into(), length.min(count as u32).into());
        self.excel.book.apply(look.into())
    }

    /// Puts other letters in the place of some, and keeps the looks of the rest.
    fn replace_letters(&mut self, range: &Range, (start, length): Span, new: &str) -> Res {
        let area = range.first()?;
        let runs = self.cell_runs(range)?;
        let (first, last) = (start as usize - 1, (start as usize - 1) + length as usize);
        let mut out: Vec<RichRun> = Vec::new();
        let mut at = 0;
        let mut is_placed = false;
        for run in runs {
            let mut text = String::new();
            for letter in run.text.chars() {
                if at == first && !is_placed {
                    text.push_str(new);
                    is_placed = true;
                }
                if at < first || at >= last {
                    text.push(letter);
                }
                at += 1;
            }
            out.push(RichRun {
                text,
                font: run.font,
            });
        }
        if !is_placed {
            match out.last_mut() {
                Some(run) => run.text.push_str(new),
                None => out.push(RichRun {
                    text: new.to_owned(),
                    font: None,
                }),
            }
        }
        let text: String = out.iter().map(|r| r.text.as_str()).collect();
        if out.iter().all(|r| r.font.is_none()) {
            let value = value::Value::from(text);
            let first = Area::cell(area.top, area.left);
            let first = self.excel.new_range(range.sheet, vec![first], By::Cells);
            self.range_put(&first, "value", &Args::default(), value)?;
            return Ok(Value::Bool(true));
        }
        let text = Written::Text(text);
        self.excel
            .book
            .write(range.sheet, area.top, area.left, text)?;
        let mut at = 1;
        for run in out {
            let count = run.text.chars().count() as u32;
            if let Some(font) = run.font.filter(|_| count > 0) {
                self.look_letters(range, (at, count), whole_look(&font))?;
            }
            at += count;
        }
        Ok(Value::Bool(true))
    }

    /// The look of the first cell with everything that changes it.
    fn shown_style(&mut self, range: &Range) -> Res<model::Style> {
        let area = range.first()?;
        // Conditional formats of the macro are only in the log so far.
        self.excel.book.refresh()?;
        self.excel.book.calculate();
        let index = self.excel.book.index(range.sheet)?;
        let stamp = self.excel.book.stamp();
        let known = self.excel.known_looks.take();
        let known = known.filter(|k| (k.0, k.1) == (stamp, range.sheet));
        if known.is_none() {
            let cells = self.excel.book.model.sheets[index].stored_area();
            self.charge_steps(cells.map_or(0, |a| a.cells().min(1 << 20) as usize) / 16)?;
        }
        let model = &self.excel.book.model;
        let looks = match known {
            Some((_, _, facts)) => Looks::with_facts(model, index, facts),
            None => Looks::new(model, index),
        };
        let shown = looks.at(area.top, area.left).map(|l| l.style);
        let own = model.sheets[index].style_at(area.top, area.left);
        let style = shown.unwrap_or_else(|| model.style(own).clone());
        self.excel.known_looks = Some((stamp, range.sheet, looks.into_facts()));
        Ok(style)
    }
}

/// Everything about a font, with the keys of the "format_text" operation.
fn whole_look(font: &Font) -> serde_json::Map<String, serde_json::Value> {
    let script = match font.script {
        0 => "none",
        1.. => "super",
        _ => "sub",
    };
    let color = font.color.map(crate::sheets::styles::to_hex);
    let look = json!({
        "bold": font.bold, "italic": font.italic, "underline": font.underline,
        "strike": font.strike, "font": &*font.name, "size": font.size, "script": script,
        "color": color.unwrap_or_else(|| "none".into()),
    });
    look.as_object().cloned().unwrap_or_default()
}

/// Puts areas next to each other together, as a list of single cells is easier to read as one.
fn joined(areas: Vec<Area>) -> Vec<Area> {
    let mut out: Vec<Area> = Vec::new();
    for area in areas {
        let next = out.iter_mut().find(|a| {
            let is_below = (a.left, a.right) == (area.left, area.right)
                && (a.top..=a.bottom + 1).contains(&area.top);
            let is_right = (a.top, a.bottom) == (area.top, area.bottom)
                && (a.left..=a.right + 1).contains(&area.left);
            is_below || is_right
        });
        match next {
            Some(next) => *next = next.union(area),
            None => out.push(area),
        }
    }
    out
}
