//! Changes the references in a formula and leaves everything else as it was typed.

use super::functions::prefix_of;
use super::token::{Corner, Reference, SheetPrefix, Tok, Token, brackets_end, same_name, tokenize};
use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS};

pub(super) const LOST: &str = "#REF!";

/// Rows or columns that were added or removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shift {
    /// Whether columns moved instead of rows.
    pub columns: bool,
    /// The first row or column that was added or removed.
    pub at: u32,
    pub count: u32,
    pub delete: bool,
}

impl Shift {
    fn limit(self) -> u32 {
        if self.columns { MAX_COLS } else { MAX_ROWS }
    }

    /// Where a single row or column went, or none when it is gone.
    pub fn position(self, index: u32) -> Option<u32> {
        if index < self.at {
            return Some(index);
        }
        if self.delete {
            return (index - self.at >= self.count).then(|| index - self.count);
        }
        index.checked_add(self.count).filter(|&i| i < self.limit())
    }

    /// Where the row or column that is now at `index` was before.
    pub fn origin(self, index: u32) -> u32 {
        match (index < self.at, self.delete) {
            (true, _) => index,
            (false, true) => (index + self.count).min(self.limit() - 1),
            (false, false) => index.saturating_sub(self.count),
        }
    }

    /// Where a span went, or none when all of it is gone.
    pub fn span(self, first: u32, last: u32) -> Option<(u32, u32)> {
        if first == 0 && last == self.limit() - 1 {
            return Some((first, last));
        }
        if !self.delete {
            let first = self.position(first)?;
            return Some((first, self.position(last).unwrap_or(self.limit() - 1)));
        }
        let end = self.at + self.count;
        let new_first = if first < self.at {
            first
        } else {
            first.max(end) - self.count
        };
        let new_last = if last < self.at {
            last
        } else if last < end {
            self.at.checked_sub(1)?
        } else {
            last - self.count
        };
        (new_first <= new_last).then_some((new_first, new_last))
    }

    /// Where an area went.
    pub fn area(self, area: crate::sheets::model::Area) -> Option<crate::sheets::model::Area> {
        let mut area = area;
        if self.columns {
            (area.left, area.right) = self.span(area.left, area.right)?;
        } else {
            (area.top, area.bottom) = self.span(area.top, area.bottom)?;
        }
        Some(area)
    }

    fn reference(self, reference: Reference) -> Option<Reference> {
        let get = |c: Corner| if self.columns { c.col } else { c.row };
        let set = |c: Corner, value: u32| {
            if self.columns {
                Corner {
                    col: Some(value),
                    ..c
                }
            } else {
                Corner {
                    row: Some(value),
                    ..c
                }
            }
        };
        let Some(first) = get(reference.first) else {
            // Whole columns do not notice rows moving, and the other way around.
            return Some(reference);
        };
        let Some(last_corner) = reference.last else {
            return Some(Reference {
                first: set(reference.first, self.position(first)?),
                last: None,
            });
        };
        let last = get(last_corner)?;
        let (low, high) = self.span(first.min(last), first.max(last))?;
        let (first, last) = if first <= last {
            (low, high)
        } else {
            (high, low)
        };
        Some(Reference {
            first: set(reference.first, first),
            last: Some(set(last_corner, last)),
        })
    }
}

/// Rebuilds a formula, replacing the tokens for which `change` returns text. A formula that cannot
/// be read stays as it is.
pub(super) fn replace(
    formula: &str,
    mut change: impl FnMut(&Tok, &str) -> Option<String>,
) -> String {
    let Ok(tokens) = tokenize(formula) else {
        return formula.to_owned();
    };
    let mut out = String::with_capacity(formula.len() + 8);
    for token in tokens {
        let raw = &formula[token.span];
        match change(&token.tok, raw) {
            Some(new) => out.push_str(&new),
            None => out.push_str(raw),
        }
    }
    out
}

/// The sheet part of a reference as it was typed, with its exclamation mark.
fn prefix_text<'a>(raw: &'a str, prefix: &Option<SheetPrefix>) -> &'a str {
    match prefix {
        Some(_) => raw.rfind('!').map_or("", |i| &raw[..=i]),
        None => "",
    }
}

/// Moves relative references, as when a formula is copied to another cell.
pub fn copy_shift(formula: &str, rows: i64, cols: i64) -> String {
    move_relative(formula, rows, cols, false)
}

/// Like [`copy_shift`], but references that leave the sheet come back on the other side, as the
/// ones in defined names do.
pub fn wrapping_shift(formula: &str, rows: i64, cols: i64) -> String {
    move_relative(formula, rows, cols, true)
}

fn move_relative(formula: &str, rows: i64, cols: i64, wrap: bool) -> String {
    let moved = |value: Option<u32>, fixed: bool, delta: i64, limit: u32| match value {
        Some(v) if !fixed => {
            let mut next = i64::from(v) + delta;
            if wrap {
                next = next.rem_euclid(i64::from(limit));
            }
            (0..i64::from(limit))
                .contains(&next)
                .then_some(Some(next as u32))
        }
        other => Some(other),
    };
    let corner = |c: Corner| {
        Some(Corner {
            row: moved(c.row, c.row_fixed, rows, MAX_ROWS)?,
            col: moved(c.col, c.col_fixed, cols, MAX_COLS)?,
            ..c
        })
    };
    replace(formula, |tok, raw| {
        let Tok::Reference(prefix, reference) = tok else {
            return None;
        };
        let new = corner(reference.first).and_then(|first| {
            let last = match reference.last {
                Some(last) => Some(corner(last)?),
                None => None,
            };
            Some(Reference { first, last })
        });
        let before = prefix_text(raw, prefix);
        Some(match new {
            Some(new) => format!("{before}{new}"),
            None => format!("{before}{LOST}"),
        })
    })
}

/// Follows rows or columns that were added to or removed from `sheet`. `own_sheet` says whether
/// references without a sheet name are to that sheet.
pub fn structure_shift(formula: &str, sheet: &str, own_sheet: bool, shift: Shift) -> String {
    // Most formulas are before the change, and need no closer look.
    let mut numbers = formula.split(|c: char| !c.is_ascii_digit());
    let is_after = |n: &str| !n.is_empty() && n.parse::<u32>().is_ok_and(|n| n > shift.at);
    if !shift.columns && !numbers.any(is_after) {
        return formula.to_owned();
    }
    replace(formula, |tok, raw| {
        let Tok::Reference(prefix, reference) = tok else {
            return None;
        };
        let affected = match prefix {
            Some(prefix) => prefix.is(sheet),
            None => own_sheet,
        };
        if !affected {
            return None;
        }
        let before = prefix_text(raw, prefix);
        Some(match shift.reference(*reference) {
            Some(new) => format!("{before}{new}"),
            None => format!("{before}{LOST}"),
        })
    })
}

/// Follows deleted rows or columns in a formula that is written for the first cell of an area, such
/// as the one of a rule. When that cell goes, the formula counts from the new first cell, and what
/// it says about neighbors stays true: `A2<>A1` is still about the row above.
pub fn anchored_shift(
    formula: &str,
    sheet: &str,
    shift: Shift,
    old: (u32, u32),
    new: crate::sheets::model::Area,
) -> String {
    let delta = |a: u32, b: u32| i64::from(a) - i64::from(b);
    let lost = formula.matches(LOST).count();
    let mut result = None;
    // The last cell helps when the formula reads deleted cells next to the first one.
    for (row, col) in [(new.top, new.left), (new.bottom, new.right)] {
        let from = if shift.columns {
            (row, shift.origin(col))
        } else {
            (shift.origin(row), col)
        };
        let moved = wrapping_shift(formula, delta(from.0, old.0), delta(from.1, old.1));
        let moved = structure_shift(&moved, sheet, true, shift);
        let moved = wrapping_shift(&moved, delta(new.top, row), delta(new.left, col));
        if moved.matches(LOST).count() <= lost {
            return moved;
        }
        result.get_or_insert(moved);
    }
    result.unwrap_or_default()
}

/// Cells that were cut from one place and put in another.
pub struct Relocation<'a> {
    pub from_sheet: &'a str,
    pub to_sheet: &'a str,
    pub from: Area,
    pub to: Area,
    /// Names that only the first sheet knows.
    pub local_names: &'a [String],
}

/// Who reads the cells that move.
#[derive(Clone, Copy, Default)]
pub struct Reader<'a> {
    /// The sheet of the formula before the move, which defined names and charts do not have.
    pub sheet: Option<&'a str>,
    /// Whether the formula is among the cells that move.
    pub moves: bool,
    /// The rows and columns after the first cell that share the formula, as in a rule.
    pub spread: (u32, u32),
}

/// What happens to a reference when cells move.
enum Fate {
    Same,
    /// It follows the cells to their new sheet.
    Moved(Reference),
    /// It gets longer, because its end moved away from it.
    Grown(Reference),
    Lost,
}

impl Relocation<'_> {
    fn is_same_sheet(&self) -> bool {
        same_name(self.from_sheet, self.to_sheet)
    }

    fn delta(&self) -> (i64, i64) {
        let delta = |to: u32, from: u32| i64::from(to) - i64::from(from);
        (
            delta(self.to.top, self.from.top),
            delta(self.to.left, self.from.left),
        )
    }

    fn fate(&self, reference: Reference, sheet: &str, spread: (u32, u32)) -> Fate {
        let area = swept(reference, spread);
        let (rows, cols) = self.delta();
        let is_source = same_name(sheet, self.from_sheet);
        if is_source && self.from.covers(area) {
            let add = |value: Option<u32>, delta: i64| {
                value.map(|v| u32::try_from(i64::from(v) + delta).unwrap_or(v))
            };
            let corner = |c: Corner| Corner {
                row: add(c.row, rows),
                col: add(c.col, cols),
                ..c
            };
            return Fate::Moved(Reference {
                first: corner(reference.first),
                last: reference.last.map(corner),
            });
        }
        if is_source && self.is_same_sheet() && spread == (0, 0) {
            if let Some(grown) = self.grow(reference, area) {
                return Fate::Grown(grown);
            }
            if self.from.intersect(area).is_some() {
                return Fate::Same;
            }
        }
        if same_name(sheet, self.to_sheet) && self.to.covers(area) {
            return Fate::Lost;
        }
        Fate::Same
    }

    /// An area whose first or last rows or columns moved away from the rest of it still ends there.
    fn grow(&self, reference: Reference, area: Area) -> Option<Reference> {
        reference.last?;
        let (rows, cols) = self.delta();
        let from = self.from;
        let end = |(first, last): (u32, u32), (cut_first, cut_last): (u32, u32), delta: i64| {
            let old = match delta {
                1.. if cut_first > first && cut_first <= last && cut_last >= last => last,
                ..=-1 if cut_first <= first && cut_last >= first && cut_last < last => first,
                _ => return None,
            };
            Some((old, u32::try_from(i64::from(old) + delta).ok()?))
        };
        let edit = |change: &dyn Fn(Corner) -> Corner| Reference {
            first: change(reference.first),
            last: reference.last.map(change),
        };
        if cols == 0 && from.left <= area.left && from.right >= area.right {
            let (old, new) = end((area.top, area.bottom), (from.top, from.bottom), rows)?;
            return Some(edit(&|c| Corner {
                row: c.row.map(|row| if row == old { new } else { row }),
                ..c
            }));
        }
        if rows == 0 && from.top <= area.top && from.bottom >= area.bottom {
            let (old, new) = end((area.left, area.right), (from.left, from.right), cols)?;
            return Some(edit(&|c| Corner {
                col: c.col.map(|col| if col == old { new } else { col }),
                ..c
            }));
        }
        None
    }

    /// A formula, in the form files have it, after the cells moved. References to cells that others
    /// were put on are lost.
    pub fn follow(&self, formula: &str, reader: Reader<'_>) -> String {
        let is_same_sheet = self.is_same_sheet();
        let leaves = reader.moves && !is_same_sheet;
        let own = |raw: &str| format!("{}!{raw}", quote_sheet(self.from_sheet));
        replace(formula, |tok, raw| {
            let (prefix, reference) = match tok {
                Tok::Reference(prefix, reference) => (prefix, *reference),
                Tok::Name(None, name)
                    if leaves && self.local_names.iter().any(|n| same_name(n, name)) =>
                {
                    return Some(own(raw));
                }
                _ => return None,
            };
            let sheet = match prefix {
                Some(prefix) if prefix.external || prefix.last.is_some() => return None,
                Some(prefix) => prefix.name.as_str(),
                None => reader.sheet?,
            };
            let before = prefix_text(raw, prefix);
            match self.fate(reference, sheet, reader.spread) {
                Fate::Same if leaves && prefix.is_none() => Some(own(raw)),
                Fate::Same => None,
                Fate::Grown(new) => Some(format!("{before}{new}")),
                Fate::Lost => Some(format!("{before}{LOST}")),
                Fate::Moved(new) if is_same_sheet => Some(format!("{before}{new}")),
                Fate::Moved(new) => {
                    let is_home =
                        reader.moves || reader.sheet.is_some_and(|s| same_name(s, self.to_sheet));
                    Some(if is_home && prefix.is_none() {
                        new.to_string()
                    } else {
                        format!("{}!{new}", quote_sheet(self.to_sheet))
                    })
                }
            }
        })
    }
}

/// The cells that a reference names from all cells that share its formula.
fn swept(reference: Reference, spread: (u32, u32)) -> Area {
    let mut area = reference.area();
    for corner in [Some(reference.first), reference.last]
        .into_iter()
        .flatten()
    {
        if let Some(row) = corner.row.filter(|_| !corner.row_fixed) {
            area.bottom = area.bottom.max(row.saturating_add(spread.0));
        }
        if let Some(col) = corner.col.filter(|_| !corner.col_fixed) {
            area.right = area.right.max(col.saturating_add(spread.1));
        }
    }
    Area {
        bottom: area.bottom.min(MAX_ROWS - 1),
        right: area.right.min(MAX_COLS - 1),
        ..area
    }
}

/// Whether a formula has a reference that depends on the cell it is used in.
pub fn has_relative(formula: &str) -> bool {
    let is_loose =
        |c: Corner| (c.row.is_some() && !c.row_fixed) || (c.col.is_some() && !c.col_fixed);
    tokenize(formula).is_ok_and(|tokens| {
        tokens.iter().any(|t| match &t.tok {
            Tok::Reference(_, r) => is_loose(r.first) || r.last.is_some_and(is_loose),
            _ => false,
        })
    })
}

/// A sheet name as it is written before an exclamation mark.
pub fn quote_sheet(name: &str) -> String {
    let plain = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
        && !name.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && !matches!(
            tokenize(name).as_deref(),
            Ok([only]) if !matches!(only.tok, Tok::Name(..))
        )
        && !is_r1c1(name);
    if plain {
        name.to_owned()
    } else {
        format!("'{}'", name.replace('\'', "''"))
    }
}

/// Names like R1C1 are references in Excel's other notation and need quotes.
fn is_r1c1(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    let rest = upper
        .strip_prefix('R')
        .map(|r| r.trim_start_matches(|c: char| c.is_ascii_digit()));
    match rest {
        Some("") => true,
        Some(rest) => rest
            .strip_prefix('C')
            .is_some_and(|c| c.bytes().all(|b| b.is_ascii_digit())),
        None => upper
            .strip_prefix('C')
            .is_some_and(|c| c.bytes().all(|b| b.is_ascii_digit())),
    }
}

/// Follows a sheet to its new name, or marks references to it as lost when `new` is missing.
pub fn rename_sheet(formula: &str, old: &str, new: Option<&str>) -> String {
    replace(formula, |tok, _| {
        let (prefix, rest) = match tok {
            Tok::Reference(Some(prefix), reference) => (prefix, reference.to_string()),
            Tok::Name(Some(prefix), name) => (prefix, name.clone()),
            _ => return None,
        };
        if prefix.external {
            return None;
        }
        let same = |name: &str| super::token::same_name(name, old);
        let Some(new) = new else {
            // References across sheets need the sheet order: see [`delete_sheet`].
            return prefix.is(old).then(|| LOST.to_owned());
        };
        match &prefix.last {
            None if same(&prefix.name) => Some(format!("{}!{rest}", quote_sheet(new))),
            Some(last) if same(&prefix.name) || same(last) => {
                let first = if same(&prefix.name) {
                    new
                } else {
                    &prefix.name
                };
                let last = if same(last) { new } else { last };
                let both = quote_sheet(&format!("{first}:{last}"));
                Some(format!("{both}!{rest}"))
            }
            _ => None,
        }
    })
}

/// Takes a sheet out of a formula. `order` has the names of all sheets as they were. References to
/// the sheet are lost, and those that run from or to it go on with the next sheet.
pub fn delete_sheet(formula: &str, sheet: &str, order: &[String]) -> String {
    let kept = replace(formula, |tok, _| {
        let (Some(prefix), rest) = (match tok {
            Tok::Reference(prefix, reference) => (prefix, reference.to_string()),
            Tok::Name(prefix, name) => (prefix, name.clone()),
            _ => return None,
        }) else {
            return None;
        };
        let (mut first, mut last) = sheet_span(prefix, order)?;
        let gone = place_of(sheet, order)?;
        if first == last && first == gone {
            return Some(LOST.to_owned());
        }
        let next = |from: usize, to: usize| if from < to { from + 1 } else { from - 1 };
        if first == gone {
            first = next(first, last);
        } else if last == gone {
            last = next(last, first);
        } else {
            return None;
        }
        let sheets = if first == last {
            quote_sheet(&order[first])
        } else {
            quote_sheet(&format!("{}:{}", order[first], order[last]))
        };
        Some(format!("{sheets}!{rest}"))
    });
    rename_sheet(&kept, sheet, None)
}

fn place_of(sheet: &str, order: &[String]) -> Option<usize> {
    let mut names = order.iter();
    names.position(|name| super::token::same_name(name, sheet))
}

/// The places of the first and last sheet of a reference across sheets.
fn sheet_span(prefix: &SheetPrefix, order: &[String]) -> Option<(usize, usize)> {
    let last = prefix.last.as_ref().filter(|_| !prefix.external)?;
    Some((place_of(&prefix.name, order)?, place_of(last, order)?))
}

/// Whether a formula has a reference across sheets that includes the one at `place`.
pub fn runs_across(formula: &str, place: usize, order: &[String]) -> bool {
    tokenize(formula).is_ok_and(|tokens| {
        tokens.iter().any(|t| match &t.tok {
            Tok::Reference(Some(prefix), _) | Tok::Name(Some(prefix), _) => {
                sheet_span(prefix, order)
                    .is_some_and(|(a, b)| (a.min(b)..=a.max(b)).contains(&place))
            }
            _ => false,
        })
    })
}

/// Follows a table to its new name.
pub fn rename_table(formula: &str, old: &str, new: &str) -> String {
    replace(formula, |tok, _| match tok {
        Tok::Table(name, columns) if super::token::same_name(name, old) => {
            Some(format!("{new}{columns}"))
        }
        _ => None,
    })
}

/// Follows columns of a table to their new names. `own` says whether the formula is inside the
/// table, where its name can be left out.
pub fn rename_columns(
    formula: &str,
    table: &str,
    own: bool,
    renamed: &[(String, String)],
) -> String {
    replace(formula, |tok, _| {
        let Tok::Table(name, columns) = tok else {
            return None;
        };
        if !(super::token::same_name(name, table) || name.is_empty() && own) {
            return None;
        }
        let mut out = String::with_capacity(columns.len());
        let mut part = String::new();
        let mut chars = columns.chars();
        let mut changed = false;
        while let Some(c) = chars.next() {
            match c {
                '\'' => {
                    part.push(c);
                    part.extend(chars.next());
                }
                '[' | ']' => {
                    let (at, column) = match part.strip_prefix('@') {
                        Some(rest) if c == ']' => ("@", rest),
                        _ => ("", part.as_str()),
                    };
                    let plain = unescape_column(column);
                    let new = renamed
                        .iter()
                        .find(|r| super::token::same_name(&r.0, &plain));
                    match new.filter(|_| c == ']' && !column.starts_with('#')) {
                        Some((_, new)) => {
                            changed = true;
                            let new = escape_column(new);
                            let simple = new.chars().all(|c| c.is_alphanumeric() || c == '_');
                            out.push_str(at);
                            if at.is_empty() || simple {
                                out.push_str(&new);
                            } else {
                                out.push_str(&format!("[{new}]"));
                            }
                        }
                        None => out.push_str(&part),
                    }
                    part.clear();
                    out.push(c);
                }
                _ => part.push(c),
            }
        }
        out.push_str(&part);
        changed.then(|| format!("{name}{out}"))
    })
}

fn unescape_column(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        out.extend(if c == '\'' { chars.next() } else { Some(c) });
    }
    out
}

pub fn escape_column(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if matches!(c, '[' | ']' | '#' | '\'') {
            out.push('\'');
        }
        out.push(c);
    }
    out
}

/// Whether a formula uses a defined name or a table.
pub fn uses_name(formula: &str, name: &str) -> bool {
    tokenize(formula).is_ok_and(|tokens| {
        tokens.iter().any(|t| {
            matches!(&t.tok, Tok::Name(_, n) | Tok::Table(n, _) if super::token::same_name(n, name))
        })
    })
}

const THIS_ROW: &str = "[#This Row]";

/// The pieces of a formula, and where its parentheses end.
struct Pieces {
    tokens: Vec<Token>,
    /// What each token is written as.
    text: Vec<String>,
    /// For each opening parenthesis or brace the place after its end, else zero.
    ends: Vec<usize>,
}

impl Pieces {
    fn new(formula: &str) -> Option<Self> {
        let tokens = tokenize(formula).ok()?;
        let text = tokens.iter().map(|t| formula[t.span.clone()].to_owned());
        let text = text.collect();
        let mut ends = vec![0; tokens.len()];
        let mut open = Vec::new();
        for (i, token) in tokens.iter().enumerate() {
            match token.tok {
                Tok::Open | Tok::OpenBrace | Tok::Function(_) => open.push(i),
                Tok::Close | Tok::CloseBrace => ends[open.pop()?] = i + 1,
                _ => {}
            }
        }
        open.is_empty().then_some(Self { text, ends, tokens })
    }

    fn tok(&self, at: usize) -> Option<&Tok> {
        self.tokens.get(at).map(|t| &t.tok)
    }

    fn after_space(&self, at: usize) -> usize {
        at + usize::from(self.tok(at) == Some(&Tok::Space))
    }

    /// The end of a value: a reference, a name, a call, or something in parentheses.
    fn value_end(&self, start: usize) -> Option<usize> {
        let mut end = match self.tok(start)? {
            Tok::Open | Tok::OpenBrace | Tok::Function(_) => self.ends[start],
            Tok::Space
            | Tok::Operator(_)
            | Tok::Close
            | Tok::CloseBrace
            | Tok::Comma
            | Tok::Semicolon => return None,
            _ => start + 1,
        };
        loop {
            match self.tok(end) {
                Some(Tok::Operator("#")) => end += 1,
                Some(Tok::Open) if self.tok(end - 1) == Some(&Tok::Close) => end = self.ends[end],
                _ => return (end > start).then_some(end),
            }
        }
    }

    /// The end of what an at sign in front of `start` belongs to, which can be a range or an
    /// overlap of ranges.
    fn operand_end(&self, start: usize) -> Option<usize> {
        let mut at = self.after_space(start);
        while let Some(Tok::Operator("@" | "+" | "-")) = self.tok(at) {
            at = self.after_space(at + 1);
        }
        let mut end = self.value_end(at)?;
        loop {
            let next = self.after_space(end);
            match self.tok(next) {
                Some(Tok::Operator(":")) => end = self.value_end(self.after_space(next + 1))?,
                Some(Tok::Reference(..) | Tok::Name(..) | Tok::Function(_) | Tok::Table(..))
                    if next > end =>
                {
                    end = self.value_end(next)?;
                }
                _ => return Some(end),
            }
        }
    }
}

/// Writes a formula the way files have it: with prefixes before functions that came after Excel
/// 2007, and with functions and names for `A1#`, `@A1:A3`, and `[@Price]`. `table` is the one the
/// formula is in, whose name people can leave out.
pub fn to_file(formula: &str, table: Option<&str>) -> String {
    let Some(mut pieces) = Pieces::new(formula) else {
        return formula.to_owned();
    };
    let is_function =
        |tok: &Tok, name: &str| matches!(tok, Tok::Function(f) if f.eq_ignore_ascii_case(name));
    let has_variables = pieces
        .tokens
        .iter()
        .any(|t| is_function(&t.tok, "LET") || is_function(&t.tok, "LAMBDA"));
    let mut variables: Vec<String> = Vec::new();
    if has_variables {
        collect_variables(&pieces.tokens, &mut variables);
    }
    let mut before = vec![0; pieces.tokens.len()];
    let mut after = vec![0; pieces.tokens.len()];
    // Where the value that a number sign can follow begins.
    let mut starts: Vec<usize> = Vec::new();
    let mut start = 0;
    for i in 0..pieces.tokens.len() {
        let is_invoked = i > 0 && pieces.tokens[i - 1].tok == Tok::Close;
        match &pieces.tokens[i].tok {
            Tok::Function(_) => starts.push(i),
            Tok::Open => starts.push(if is_invoked { start } else { i }),
            Tok::Close => start = starts.pop().unwrap_or(0),
            Tok::Operator("#") => {}
            _ => start = i,
        }
        match &pieces.tokens[i].tok {
            Tok::Function(name) => {
                if let Some(prefix) = prefix_of(name) {
                    pieces.text[i].insert_str(0, prefix);
                }
            }
            Tok::Name(None, name) if variables.iter().any(|v| v.eq_ignore_ascii_case(name)) => {
                pieces.text[i] = format!("_xlpm.{name}");
            }
            Tok::Table(name, columns) => {
                let name = match name.as_str() {
                    "" => table.unwrap_or_default(),
                    name => name,
                };
                pieces.text[i] = format!("{name}{}", columns_to_file(columns));
            }
            Tok::Operator("#") if i > 0 => {
                if pieces.tok(start) == Some(&Tok::Open) && pieces.ends[start] == i {
                    // The parentheses become those of the function.
                    pieces.text[i].clear();
                } else {
                    pieces.text[i] = ")".into();
                }
                before[start] += 1;
            }
            Tok::Operator("@") => {
                let Some(end) = pieces.operand_end(i + 1) else {
                    continue;
                };
                pieces.text[i] = "_xlfn.SINGLE".into();
                if pieces.tok(i + 1) != Some(&Tok::Open) || pieces.ends[i + 1] != end {
                    pieces.text[i].push('(');
                    after[end - 1] += 1;
                }
            }
            _ => {}
        }
    }
    let mut out = String::with_capacity(formula.len() + 32);
    for (i, text) in pieces.text.iter().enumerate() {
        for n in 0..before[i] {
            out.push_str("_xlfn.ANCHORARRAY");
            // The innermost call takes over the parentheses of its value.
            if n + 1 < before[i] || pieces.tokens[i].tok != Tok::Open {
                out.push('(');
            }
        }
        out.push_str(text);
        out.extend(std::iter::repeat_n(')', after[i]));
    }
    out
}

/// Turns `[@Price]` into `[[#This Row],[Price]]`.
fn columns_to_file(columns: &str) -> String {
    let inner = columns.strip_prefix("[@").and_then(|c| c.strip_suffix(']'));
    match inner.map(str::trim) {
        None => columns.to_owned(),
        Some("") => THIS_ROW.to_owned(),
        Some(list) if list.starts_with('[') => format!("[{THIS_ROW},{list}]"),
        Some(column) => format!("[{THIS_ROW},[{column}]]"),
    }
}

/// Turns `[[#This Row],[Price]]` into `[@Price]`.
fn columns_from_file(columns: &str) -> Option<String> {
    if columns == THIS_ROW {
        return Some("[@]".into());
    }
    let list = columns
        .strip_prefix('[')?
        .strip_prefix(THIS_ROW)?
        .strip_prefix(',')?
        .strip_suffix(']')?;
    let is_one = brackets_end(list, 0) == Some(list.len());
    let name = list.strip_prefix('[')?.strip_suffix(']')?;
    let is_plain = name.chars().all(|c| c.is_alphanumeric() || c == '_');
    Some(if is_one && is_plain {
        format!("[@{name}]")
    } else {
        format!("[@{list}]")
    })
}

/// The names LET and LAMBDA define: the ones right before a comma in their own argument list.
fn collect_variables(tokens: &[Token], variables: &mut Vec<String>) {
    let mut stack: Vec<(bool, bool, usize)> = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        match &token.tok {
            Tok::Function(name) => {
                let is_let = name.eq_ignore_ascii_case("LET");
                stack.push((is_let, name.eq_ignore_ascii_case("LAMBDA"), 0));
            }
            Tok::Open => stack.push((false, false, 0)),
            Tok::Close => {
                stack.pop();
            }
            Tok::Comma => {
                if let Some(top) = stack.last_mut() {
                    top.2 += 1;
                }
            }
            Tok::Name(None, name) => {
                let next = tokens[i + 1..].iter().find(|t| t.tok != Tok::Space);
                let before_comma = next.is_some_and(|t| t.tok == Tok::Comma);
                if before_comma
                    && stack
                        .last()
                        .is_some_and(|(is_let, lambda, n)| *lambda || (*is_let && n % 2 == 0))
                {
                    variables.push(name.clone());
                }
            }
            _ => {}
        }
    }
}

/// Shows a formula from a file the way Excel does, the reverse of [`to_file`]. Forms that would not
/// come back the same stay as they are.
pub fn from_file(formula: &str) -> String {
    if !formula.contains("_xl") && !formula.contains(THIS_ROW) {
        return formula.to_owned();
    }
    if let Some(shown) = shown_form(formula)
        && to_file(&shown, None) == formula
        && super::parse::parse(&shown).is_ok()
    {
        return shown;
    }
    replace(formula, |tok, raw| match tok {
        Tok::Function(_) => known_function(raw).map(str::to_owned),
        Tok::Name(None, name) => name.strip_prefix("_xlpm.").map(str::to_owned),
        _ => None,
    })
}

/// A function without its prefix. Excel shows the prefix of functions it does not know.
fn known_function(raw: &str) -> Option<&str> {
    let name = ["_xlfn._xlws.", "_xlfn.", "_xlws."]
        .iter()
        .find_map(|prefix| raw.strip_prefix(prefix))?;
    let bare = name.trim_end_matches('(');
    (prefix_of(bare).is_some() || super::functions::is_supported(bare)).then_some(name)
}

fn shown_form(formula: &str) -> Option<String> {
    let mut pieces = Pieces::new(formula)?;
    for i in 0..pieces.tokens.len() {
        let (first, end) = (i + 1, pieces.ends[i].saturating_sub(1));
        match &pieces.tokens[i].tok {
            Tok::Function(name) if name == "_xlfn.ANCHORARRAY" => {
                let is_bare = match pieces.tok(first)? {
                    Tok::Reference(_, reference) => reference.last.is_none(),
                    Tok::Name(..) | Tok::Function(_) => true,
                    _ => false,
                };
                let is_bare = is_bare && pieces.value_end(first) == Some(end);
                pieces.text[i] = if is_bare { "" } else { "(" }.into();
                pieces.text[end] = if is_bare { "#" } else { ")#" }.into();
            }
            Tok::Function(name) if name == "_xlfn.SINGLE" => {
                let is_bare = !matches!(pieces.tok(first)?, Tok::Space | Tok::Open)
                    && pieces.operand_end(first) == Some(end);
                pieces.text[i] = if is_bare { "@" } else { "@(" }.into();
                pieces.text[end] = if is_bare { "" } else { ")" }.into();
            }
            Tok::Function(_) => {
                if let Some(name) = known_function(&pieces.text[i]) {
                    pieces.text[i] = name.to_owned();
                }
            }
            Tok::Name(None, name) => {
                if let Some(name) = name.strip_prefix("_xlpm.") {
                    pieces.text[i] = name.to_owned();
                }
            }
            Tok::Table(name, columns) => {
                if let Some(columns) = columns_from_file(columns) {
                    pieces.text[i] = format!("{name}{columns}");
                }
            }
            _ => {}
        }
    }
    Some(pieces.text.concat())
}

/// Leaves out the name of the table a formula is in where Excel does: `[@Price]`.
pub fn inside_table(formula: &str, table: &str) -> String {
    replace(formula, |tok, _| match tok {
        Tok::Table(name, columns)
            if columns.starts_with("[@") && super::token::same_name(name, table) =>
        {
            Some(columns.clone())
        }
        _ => None,
    })
}

/// Whether a formula has a table reference without the name of the table, which only works inside
/// one.
pub fn needs_table(formula: &str) -> bool {
    tokenize(formula).is_ok_and(|tokens| {
        let mut tokens = tokens.iter();
        tokens.any(|t| matches!(&t.tok, Tok::Table(name, _) if name.is_empty()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn insert(at: u32, count: u32) -> Shift {
        Shift {
            columns: false,
            at,
            count,
            delete: false,
        }
    }

    fn delete(at: u32, count: u32) -> Shift {
        Shift {
            delete: true,
            ..insert(at, count)
        }
    }

    #[test]
    fn copies_shift_only_relative_references() {
        for (formula, rows, cols, expected) in [
            ("A1*$B$1", 1, 0, "A2*$B$1"),
            ("SUM(A$1:A1)+Sheet1!B1", 0, 1, "SUM(B$1:B1)+Sheet1!C1"),
            ("'My Sheet'!$A1&\"A1\"", 2, 5, "'My Sheet'!$A3&\"A1\""),
            ("LOG10(A1)", 1, 0, "LOG10(A2)"),
            ("SUM(B:B)+SUM(2:2)", 1, 1, "SUM(C:C)+SUM(3:3)"),
            ("SUM($C:C) + SUM($3:3)", 1, 1, "SUM($C:D) + SUM($3:4)"),
            (
                "Table1[[#This Row],[A1]]+XFD1",
                0,
                1,
                "Table1[[#This Row],[A1]]+#REF!",
            ),
            (
                "SUM(Sheet1:Sheet3!A1)+[1]Data!A1+#REF!",
                1,
                1,
                "SUM(Sheet1:Sheet3!B2)+[1]Data!B2+#REF!",
            ),
            ("'Fünf Ü''s'!A1", 1, 1, "'Fünf Ü''s'!B2"),
            ("A1", -1, 0, "#REF!"),
            ("1.5E3+my_A1+A1_x", 1, 1, "1.5E3+my_A1+A1_x"),
        ] {
            assert_eq!(copy_shift(formula, rows, cols), expected, "{formula}");
        }
    }

    #[test]
    fn inserted_and_deleted_rows_move_references() {
        let on_sheet = |formula: &str, shift| structure_shift(formula, "Data", true, shift);
        assert_eq!(
            on_sheet("SUM(A1:A10)+$B$5", insert(4, 2)),
            "SUM(A1:A12)+$B$7"
        );
        assert_eq!(on_sheet("SUM(A1:A3)", insert(3, 1)), "SUM(A1:A3)");
        assert_eq!(on_sheet("SUM(A2:A9)+A5", delete(3, 2)), "SUM(A2:A7)+#REF!");
        assert_eq!(on_sheet("SUM(A4:A5)", delete(3, 2)), "SUM(#REF!)");
        assert_eq!(on_sheet("SUM(A3:A5)+A:A", delete(3, 5)), "SUM(A3:A3)+A:A");
        assert_eq!(
            on_sheet("Other!A9+Data!A9", insert(0, 1)),
            "Other!A9+Data!A10"
        );
        assert_eq!(
            structure_shift("A9+data!A9", "Data", false, insert(0, 1)),
            "A9+data!A10"
        );
        let column = Shift {
            columns: true,
            ..insert(1, 1)
        };
        assert_eq!(
            on_sheet("B2+A2+SUM(A:C)+SUM(3:4)", column),
            "C2+A2+SUM(A:D)+SUM(3:4)"
        );
    }

    #[test]
    fn sheets_and_tables_are_renamed_everywhere() {
        assert_eq!(
            rename_sheet("Old!A1+'old'!B2+New!C3", "Old", Some("My Data")),
            "'My Data'!A1+'My Data'!B2+New!C3"
        );
        assert_eq!(
            rename_sheet("SUM(Old:End!A1)", "Old", Some("Start")),
            "SUM('Start:End'!A1)"
        );
        assert_eq!(rename_sheet("Old!A1*2", "Old", None), "#REF!*2");
        let order = ["Jan", "Feb", "Mar", "Q 2"].map(str::to_owned);
        for (formula, sheet, expected) in [
            ("SUM(Jan:Mar!A1)", "Jan", "SUM('Feb:Mar'!A1)"),
            ("SUM(Jan:Mar!A1)", "Mar", "SUM('Jan:Feb'!A1)"),
            ("SUM(Mar:Jan!A1)", "mar", "SUM('Feb:Jan'!A1)"),
            ("SUM(Jan:Mar!A1)+Feb!B1", "Feb", "SUM(Jan:Mar!A1)+#REF!"),
            ("SUM('Mar:Q 2'!A1)", "Mar", "SUM('Q 2'!A1)"),
            ("SUM(Jan:Jan!A1)", "Jan", "SUM(#REF!)"),
        ] {
            assert_eq!(delete_sheet(formula, sheet, &order), expected, "{formula}");
        }
        assert_eq!(
            rename_sheet("\"Old!A1\"&[1]Old!A1", "Old", Some("X")),
            "\"Old!A1\"&[1]Old!A1"
        );
        assert_eq!(
            rename_table("SUM(Sales[Total])", "sales", "Orders"),
            "SUM(Orders[Total])"
        );
        let columns = [
            ("Old [x]".to_owned(), "New".to_owned()),
            ("Qty".to_owned(), "Unit #".to_owned()),
        ];
        for (formula, own, expected) in [
            ("SUM(T[Qty])*[@Qty]", false, "SUM(T[Unit '#])*[@Qty]"),
            ("[@Qty]+Other[Qty]", true, "[@[Unit '#]]+Other[Qty]"),
            (
                "t[[#This Row],[Old '[x']]:[Qty]]",
                false,
                "t[[#This Row],[New]:[Unit '#]]",
            ),
        ] {
            assert_eq!(rename_columns(formula, "T", own, &columns), expected);
        }
        for (name, quoted) in [
            ("Data", "Data"),
            ("Q1", "'Q1'"),
            ("2024", "'2024'"),
            ("It's", "'It''s'"),
            ("R1C1", "'R1C1'"),
            ("Récap", "Récap"),
            ("TRUE", "'TRUE'"),
        ] {
            assert_eq!(quote_sheet(name), quoted);
        }
    }

    #[test]
    fn newer_functions_get_their_file_prefix() {
        for (typed, stored) in [
            ("XLOOKUP(A1,B:B,C:C)", "_xlfn.XLOOKUP(A1,B:B,C:C)"),
            (
                "SUM(FILTER(A1:A9,B1:B9>1))",
                "SUM(_xlfn._xlws.FILTER(A1:A9,B1:B9>1))",
            ),
            (
                "LET(rate, 2, rate*A1)",
                "_xlfn.LET(_xlpm.rate, 2, _xlpm.rate*A1)",
            ),
            ("SUM(A1)", "SUM(A1)"),
            ("ENCODEURL(A1)", "_xlfn.ENCODEURL(A1)"),
            ("PERCENTOF(A1,A:A)", "_xlfn.PERCENTOF(A1,A:A)"),
        ] {
            assert_eq!(to_file(typed, None), stored);
            assert_eq!(from_file(stored), typed);
        }
    }

    #[test]
    fn signs_and_rows_of_tables_are_stored_as_excel_does() {
        for (shown, stored) in [
            ("SUM(G1#)", "SUM(_xlfn.ANCHORARRAY(G1))"),
            ("'My Data'!$G$1#*2", "_xlfn.ANCHORARRAY('My Data'!$G$1)*2"),
            ("OFFSET(A1,1,0)#", "_xlfn.ANCHORARRAY(OFFSET(A1,1,0))"),
            ("(A1)#", "_xlfn.ANCHORARRAY(A1)"),
            ("@A1:A3", "_xlfn.SINGLE(A1:A3)"),
            ("-@A1#+1", "-_xlfn.SINGLE(_xlfn.ANCHORARRAY(A1))+1"),
            (
                "IF(@Names=\"a\",@INDEX(A:A,B1):C3,1)",
                "IF(_xlfn.SINGLE(Names)=\"a\",_xlfn.SINGLE(INDEX(A:A,B1):C3),1)",
            ),
            ("@(A1:A3+1)*2", "_xlfn.SINGLE(A1:A3+1)*2"),
            (
                "LET(f,LAMBDA(x,x+1),f(A1)#)",
                "_xlfn.LET(_xlpm.f,_xlfn.LAMBDA(_xlpm.x,_xlpm.x+1),_xlfn.ANCHORARRAY(f(A1)))",
            ),
            (
                "T[@Qty]*T[@[Unit Price]]+SUM(T[@[A]:[B '#]])+ROWS(T[@])+SUM(T[Qty])",
                "T[[#This Row],[Qty]]*T[[#This Row],[Unit Price]]+SUM(T[[#This Row],[A]:[B '#]])+ROWS(T[#This Row])+SUM(T[Qty])",
            ),
        ] {
            assert_eq!(to_file(shown, None), stored);
            if shown != "(A1)#" {
                assert_eq!(from_file(stored), shown);
            }
        }
        assert_eq!(
            to_file("[@Qty]+SUM([Qty])", Some("T")),
            "T[[#This Row],[Qty]]+SUM(T[Qty])"
        );
        assert_eq!(
            inside_table("T[@Qty]+U[@Qty]+T[Qty]", "t"),
            "[@Qty]+U[@Qty]+T[Qty]"
        );
        // What cannot be shown in a way that comes back the same stays readable and intact.
        for stored in [
            "_xlfn.NEWER.THING(A1)",
            "_xlfn.ANCHORARRAY((A1))",
            "_xlfn.SINGLE( A1:A2 )",
            "_xlfn.SINGLE(A1):B3",
            "A1:_xlfn.SINGLE(B1)",
            "_xlfn.SINGLE(A1,B1)",
            "T[[#this row],[Qty]]+_xlfn.SINGLE((A1))",
        ] {
            assert_eq!(to_file(&from_file(stored), None), stored);
        }
    }

    #[test]
    fn references_follow_cells_that_move() {
        let area = |a: &str| Area::parse(a).unwrap();
        let local_names = ["Rate".to_owned()];
        let to_sheet = |to_sheet, from, to| Relocation {
            from_sheet: "My data",
            to_sheet,
            from: area(from),
            to: area(to),
            local_names: &local_names,
        };
        let own = Reader {
            sheet: Some("My data"),
            ..Reader::default()
        };
        let other = Reader {
            sheet: Some("Out"),
            ..Reader::default()
        };
        let moves = Reader { moves: true, ..own };
        let same = to_sheet("My data", "B2:C5", "E4:F7");
        let away = to_sheet("Out", "B2:C5", "E4:F7");
        for (relocation, reader, old, new) in [
            (&same, own, "SUM($B$2:C5)+B1", "SUM($E$4:F7)+B1"),
            (&same, own, "E4+E4:F9", "#REF!+E4:F9"),
            (&same, other, "'My data'!B2+B2", "'My data'!E4+B2"),
            (&same, own, "B:B+2:2+\"B2\"", "B:B+2:2+\"B2\""),
            (
                &same,
                own,
                "[1]Data!B2+'My data:Out'!B2",
                "[1]Data!B2+'My data:Out'!B2",
            ),
            (&away, own, "B2+A1+Rate", "Out!E4+A1+Rate"),
            (&away, other, "'My data'!B2+E4", "Out!E4+#REF!"),
            (
                &away,
                moves,
                "B2+A1+Rate+Out!A1",
                "E4+'My data'!A1+'My data'!Rate+Out!A1",
            ),
        ] {
            assert_eq!(relocation.follow(old, reader), new, "{old}");
        }
        // A rule for ten rows reads more than the cell in its text.
        let rule = Reader {
            spread: (9, 0),
            ..own
        };
        assert_eq!(same.follow("B2+$B$2", rule), "B2+$E$4");
        assert!(has_relative("A$1") && !has_relative("$A$1:$B$2+$C:$C"));
    }
}
