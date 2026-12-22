//! References in the form R1C1, which name cells by their distance from the formula.

use std::fmt::Write as _;

use crate::sheets::formula::token::{Corner, Reference, Tok, tokenize};
use crate::sheets::model::{MAX_COLS, MAX_ROWS};

/// Writes a formula with R1C1 references, as seen from a cell.
pub fn from_a1(formula: &str, row: u32, col: u32) -> String {
    let Ok(tokens) = tokenize(formula) else {
        return formula.to_owned();
    };
    let mut out = String::new();
    for token in tokens {
        let raw = &formula[token.span];
        let Tok::Reference(_, reference) = &token.tok else {
            out.push_str(raw);
            continue;
        };
        if let Some(at) = raw.rfind('!') {
            out.push_str(&raw[..=at]);
        }
        out.push_str(&corner(reference.first, row, col));
        if let Some(last) = reference.last {
            out.push(':');
            out.push_str(&corner(last, row, col));
        }
    }
    out
}

/// Writes a formula for a cell whose rows were turned into columns. What was a row below it is then
/// a column beside it, and cells with a fixed row and column stay the same.
pub fn turned(formula: &str, from: (u32, u32), to: (u32, u32)) -> String {
    let Ok(tokens) = tokenize(formula) else {
        return formula.to_owned();
    };
    let moved = |value: u32, is_fixed: bool, own: u32, new: u32, limit: u32| {
        let value = if is_fixed {
            i64::from(value)
        } else {
            i64::from(value) - i64::from(own) + i64::from(new)
        };
        u32::try_from(value).ok().filter(|v| *v < limit)
    };
    let turn = |corner: Corner| {
        if corner.row_fixed && corner.col_fixed {
            return Some(corner);
        }
        let row = corner
            .col
            .map(|c| moved(c, corner.col_fixed, from.1, to.0, MAX_ROWS));
        let col = corner
            .row
            .map(|r| moved(r, corner.row_fixed, from.0, to.1, MAX_COLS));
        Some(Corner {
            row: row.map_or(Some(None), |r| r.map(Some))?,
            col: col.map_or(Some(None), |c| c.map(Some))?,
            row_fixed: corner.col_fixed,
            col_fixed: corner.row_fixed,
        })
    };
    let mut out = String::new();
    for token in tokens {
        let raw = &formula[token.span];
        let Tok::Reference(_, reference) = &token.tok else {
            out.push_str(raw);
            continue;
        };
        let last = reference.last.map(turn);
        let new = match (turn(reference.first), last) {
            (Some(first), None) => Some(Reference { first, last: None }),
            (Some(first), Some(Some(last))) => Some(Reference {
                first,
                last: Some(last),
            }),
            _ => None,
        };
        if let Some(at) = raw.rfind('!') {
            out.push_str(&raw[..=at]);
        }
        match new {
            Some(new) => out.push_str(&new.to_string()),
            None => out.push_str("#REF!"),
        }
    }
    out
}

fn corner(corner: Corner, row: u32, col: u32) -> String {
    let mut out = String::new();
    for (letter, value, is_fixed, own) in [
        ('R', corner.row, corner.row_fixed, row),
        ('C', corner.col, corner.col_fixed, col),
    ] {
        let Some(value) = value else { continue };
        out.push(letter);
        let distance = i64::from(value) - i64::from(own);
        // Writing to a text cannot fail.
        let _ = match (is_fixed, distance) {
            (true, _) => write!(out, "{}", value + 1),
            (false, 0) => Ok(()),
            (false, distance) => write!(out, "[{distance}]"),
        };
    }
    out
}

/// Reads a formula with R1C1 references and writes it for a cell in the usual form.
pub fn to_a1(formula: &str, row: u32, col: u32) -> String {
    let mut out = String::with_capacity(formula.len());
    let mut rest = formula;
    let mut before = ' ';
    while let Some(c) = rest.chars().next() {
        // Text and quoted sheet names stay as they are.
        if c == '"' || c == '\'' {
            let end = rest[1..].find(c).map_or(rest.len(), |at| at + 2);
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            before = c;
            continue;
        }
        let is_start = !before.is_alphanumeric() && !matches!(before, '_' | '.' | '\\');
        if is_start && let Some((reference, after)) = read(rest, row, col) {
            out.push_str(&reference);
            rest = after;
            before = 'A';
            continue;
        }
        out.push(c);
        before = c;
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// Reads an area such as `R1C1:R[2]C`. Rows or columns on their own are whole ones.
fn read(text: &str, row: u32, col: u32) -> Option<(String, &str)> {
    let (first, after) = read_corner(text, row, col)?;
    let mut reference = Reference { first, last: None };
    let mut rest = after;
    if let Some((last, after)) = after
        .strip_prefix(':')
        .and_then(|t| read_corner(t, row, col))
    {
        reference.last = Some(last);
        rest = after;
    } else if first.row.is_none() || first.col.is_none() {
        reference.last = Some(first);
    }
    Some((reference.to_string(), rest))
}

fn read_corner(text: &str, row: u32, col: u32) -> Option<(Corner, &str)> {
    let mut rest = text;
    let mut part = |letter: char, own: u32, limit: u32| {
        let after = rest.strip_prefix([letter, letter.to_ascii_lowercase()])?;
        let (value, is_fixed, after) = if let Some(inner) = after.strip_prefix('[') {
            let (distance, after) = inner.split_once(']')?;
            (
                i64::from(own) + distance.trim().parse::<i64>().ok()?,
                false,
                after,
            )
        } else {
            let end = after
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(after.len());
            match after[..end].parse::<i64>() {
                Ok(value) => (value - 1, true, &after[end..]),
                Err(_) if end == 0 => (i64::from(own), false, after),
                Err(_) => return None,
            }
        };
        let value = u32::try_from(value).ok().filter(|v| *v < limit)?;
        rest = after;
        Some((value, is_fixed))
    };
    let row = part('R', row, MAX_ROWS);
    let col = part('C', col, MAX_COLS);
    if row.is_none() && col.is_none() {
        return None;
    }
    // A longer word, such as ROUND or COUNT, or the name of a function is not a reference.
    if rest.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '(' | '!' | '[')) {
        return None;
    }
    let corner = Corner {
        row: row.map(|r| r.0),
        col: col.map(|c| c.0),
        row_fixed: row.is_some_and(|r| r.1),
        col_fixed: col.is_some_and(|c| c.1),
    };
    Some((corner, rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formulas_turn_with_their_cells() {
        // From C2 to E5.
        let turn = |formula: &str| turned(formula, (1, 2), (4, 4));
        assert_eq!(turn("A2*B2"), "E3*E4");
        assert_eq!(turn("SUM(C3:C5)+$H$1"), "SUM(F5:H5)+$H$1");
        assert_eq!(turn("$A2+Data!C$1"), "E$1+Data!$A5");
        assert_eq!(turn("SUM(C:C)"), "SUM(5:5)");
    }

    #[test]
    fn formulas_go_from_one_form_to_the_other() {
        for (a1, r1c1) in [
            ("SUM(B2:C$3)", "SUM(RC[-1]:R3C)"),
            ("Data!$A$1&\"RC\"", "Data!R1C1&\"RC\""),
            ("A1*2", "R[-1]C[-2]*2"),
            ("SUM(A:A)", "SUM(C[-2]:C[-2])"),
            ("ROUND(C2,1)+COUNT($5:$5)", "ROUND(RC,1)+COUNT(R5:R5)"),
        ] {
            assert_eq!(from_a1(a1, 1, 2), r1c1);
            assert_eq!(to_a1(r1c1, 1, 2), a1);
        }
        assert_eq!(to_a1("SUM(C1)+Rate+R", 4, 0), "SUM($A:$A)+Rate+5:5");
    }
}
