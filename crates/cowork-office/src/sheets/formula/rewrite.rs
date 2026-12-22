//! Changes the references in a formula and leaves everything else as it was typed.

use super::functions::prefix_of;
use super::token::{Corner, Reference, SheetPrefix, Tok, tokenize};
use crate::sheets::model::{MAX_COLS, MAX_ROWS};

const LOST: &str = "#REF!";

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
fn replace(formula: &str, mut change: impl FnMut(&Tok, &str) -> Option<String>) -> String {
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

fn escape_column(text: &str) -> String {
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

/// Adds the prefixes files need before functions that came after Excel 2007.
pub fn to_file(formula: &str) -> String {
    let Ok(tokens) = tokenize(formula) else {
        return formula.to_owned();
    };
    let is_function =
        |tok: &Tok, name: &str| matches!(tok, Tok::Function(f) if f.eq_ignore_ascii_case(name));
    let has_variables = tokens
        .iter()
        .any(|t| is_function(&t.tok, "LET") || is_function(&t.tok, "LAMBDA"));
    let mut variables: Vec<String> = Vec::new();
    if has_variables {
        collect_variables(&tokens, &mut variables);
    }
    replace(formula, |tok, raw| match tok {
        Tok::Function(name) => prefix_of(name).map(|prefix| format!("{prefix}{raw}")),
        Tok::Name(None, name) if variables.iter().any(|v| v.eq_ignore_ascii_case(name)) => {
            Some(format!("_xlpm.{name}"))
        }
        _ => None,
    })
}

/// The names LET and LAMBDA define: the ones right before a comma in their own argument list.
fn collect_variables(tokens: &[super::token::Token], variables: &mut Vec<String>) {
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

/// Removes the prefixes [`to_file`] adds.
pub fn from_file(formula: &str) -> String {
    if !formula.contains("_xl") {
        return formula.to_owned();
    }
    let strip = |name: &str| -> Option<String> {
        ["_xlfn._xlws.", "_xlfn.", "_xlws.", "_xlpm."]
            .iter()
            .find_map(|prefix| name.strip_prefix(prefix))
            .map(str::to_owned)
    };
    replace(formula, |tok, raw| match tok {
        Tok::Function(_) => strip(raw),
        Tok::Name(None, name) => strip(name),
        _ => None,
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
        ] {
            assert_eq!(to_file(typed), stored);
            assert_eq!(from_file(stored), typed);
        }
    }
}
