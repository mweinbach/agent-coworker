//! Formulas and references, written the way Excel has them.

use std::collections::HashMap;

use crate::sheets::formula::is_supported;
use crate::sheets::formula::parse::parse;
use crate::sheets::formula::rewrite::{to_file, wrapping_shift};
use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS};
use crate::sheets::older::formula::sheet_prefix;
use crate::sheets::older::outside::Known;

/// The longest formula that Excel accepts.
const MAX_FORMULA: usize = 8_192;
/// More links to other files than this are left out.
const MAX_OUTSIDE: usize = 1_000;
const LOST: &str = "#REF!";
/// Functions that only LibreOffice has, or that need what the new workbook leaves out.
const UNKNOWN: [&str; 6] = [
    "DDE",
    "MULTIPLE.OPERATIONS",
    "STYLE",
    "CURRENT",
    "GETPIVOTDATA",
    "EASTERSUNDAY",
];
/// Functions that have another name in Excel.
const RENAMED: [(&str, &str); 7] = [
    ("B", "BINOM.DIST.RANGE"),
    ("CHISQDIST", "CHISQ.DIST"),
    ("CHISQINV", "CHISQ.INV"),
    ("ERRORTYPE", "ERROR.TYPE"),
    ("FORMULA", "FORMULATEXT"),
    ("SKEWP", "SKEW.P"),
    ("WEEKNUM_ADD", "WEEKNUM"),
];

/// Another workbook that formulas take values from.
pub struct OutsideBook {
    pub address: String,
    pub sheets: Vec<String>,
    /// The sheet, row, and column of each value.
    pub cells: Vec<(usize, u32, u32, Known)>,
}

/// What references are to.
#[derive(Default)]
pub struct Formulas {
    /// Sheets that have another name in the new workbook.
    pub renamed: HashMap<String, String>,
    pub outside: Vec<OutsideBook>,
    /// The sheet of references that name none, for formulas that are on no sheet.
    pub own_sheet: Option<String>,
}

/// A place in a file: its sheet, and the cell as it is written.
struct Point<'t> {
    source: Option<String>,
    sheet: String,
    cell: &'t str,
}

/// Where a character is that no quotes are around.
fn find_plain(text: &str, wanted: char, is_last: bool) -> Option<usize> {
    let mut is_quoted = false;
    let mut found = None;
    for (i, c) in text.char_indices() {
        if c == '\'' {
            is_quoted = !is_quoted;
        } else if c == wanted && !is_quoted {
            found = Some(i);
            if !is_last {
                break;
            }
        }
    }
    found
}

fn unquoted(name: &str) -> String {
    let inner = name.strip_prefix('\'').and_then(|n| n.strip_suffix('\''));
    inner.map_or_else(|| name.to_owned(), |n| n.replace("''", "'"))
}

/// The address and the sheet of a name such as `'file:///a.ods'#Sheet1`.
pub fn outside_name(name: &str) -> Option<(String, &str)> {
    let at = find_plain(name, '#', false)?;
    let source = name[..at].strip_prefix('\'')?.strip_suffix('\'')?;
    Some((
        source.replace("''", "'"),
        name[at + 1..].trim_start_matches('$'),
    ))
}

fn read_point(text: &str) -> Option<Point<'_>> {
    let at = find_plain(text, '.', true)?;
    let (place, cell) = (&text[..at], &text[at + 1..]);
    let (source, sheet) = match outside_name(place) {
        Some((source, sheet)) => (Some(source), sheet),
        None => (None, place.trim_start_matches('$')),
    };
    Some(Point {
        source,
        sheet: unquoted(sheet),
        cell,
    })
}

/// Splits ranges at the spaces between them.
pub fn split_ranges(text: &str) -> impl Iterator<Item = &str> {
    let mut is_quoted = false;
    let parts = text.split(move |c: char| {
        is_quoted ^= c == '\'';
        c.is_whitespace() && !is_quoted
    });
    parts.filter(|p| !p.is_empty())
}

impl Formulas {
    fn sheet_name(&self, name: &str) -> String {
        self.renamed
            .get(name)
            .cloned()
            .unwrap_or_else(|| name.to_owned())
    }

    /// The number of another workbook, counted from one, with room for the sheet.
    pub fn outside(&mut self, address: &str, sheet: &str) -> Option<(usize, usize)> {
        let known = self.outside.iter().position(|b| b.address == address);
        let index = match known {
            Some(index) => index,
            None if self.outside.len() < MAX_OUTSIDE => {
                self.outside.push(OutsideBook {
                    address: address.to_owned(),
                    sheets: Vec::new(),
                    cells: Vec::new(),
                });
                self.outside.len() - 1
            }
            None => return None,
        };
        let sheets = &mut self.outside[index].sheets;
        let place = sheets.iter().position(|s| s == sheet).or_else(|| {
            (sheets.len() < MAX_OUTSIDE).then(|| {
                sheets.push(sheet.to_owned());
                sheets.len() - 1
            })
        })?;
        Some((index + 1, place))
    }

    /// `$Sheet1.A1:.B2` as `Sheet1!A1:B2`.
    pub fn reference(&mut self, text: &str) -> Option<String> {
        if text.contains(LOST) {
            return Some(LOST.into());
        }
        let (first, last) = match find_plain(text, ':', false) {
            Some(at) => (&text[..at], Some(&text[at + 1..])),
            None => (text, None),
        };
        let mut first = read_point(first)?;
        if let Some(own) = self.own_sheet.as_ref().filter(|_| first.sheet.is_empty()) {
            first.sheet.clone_from(own);
        }
        let last = match last {
            Some(last) => Some(read_point(last)?),
            None => None,
        };
        let book = match &first.source {
            Some(source) => Some(self.outside(source, &first.sheet)?.0),
            None => None,
        };
        let mut out = String::new();
        if !first.sheet.is_empty() {
            let name = |s: &str| {
                if book.is_some() {
                    s.to_owned()
                } else {
                    self.sheet_name(s)
                }
            };
            let end = last.as_ref().filter(|l| !l.sheet.is_empty());
            let end = end.map(|l| name(&l.sheet));
            out = sheet_prefix(book, &name(&first.sheet), end.as_deref());
            out.push('!');
        }
        out.push_str(first.cell);
        if let Some(last) = last {
            out.push(':');
            out.push_str(last.cell);
        }
        Some(out)
    }

    /// The sheet and the cells of a range such as `Sheet1.A1:Sheet1.B2`.
    pub fn area(&self, text: &str) -> Option<(String, Area)> {
        let (first, last) = match find_plain(text, ':', false) {
            Some(at) => (&text[..at], Some(&text[at + 1..])),
            None => (text, None),
        };
        let first = read_point(first)?;
        let mut cells = first.cell.replace('$', "");
        if let Some(last) = last {
            cells.push(':');
            cells.push_str(&read_point(last)?.cell.replace('$', ""));
        }
        let area = Area::parse(&cells)?;
        (area.bottom < MAX_ROWS && area.right < MAX_COLS && first.source.is_none())
            .then(|| (self.sheet_name(&first.sheet), area))
    }

    /// The ranges of a list that are on one sheet.
    pub fn areas(&self, text: &str) -> Vec<Area> {
        split_ranges(text)
            .filter_map(|range| Some(self.area(range)?.1))
            .take(MAX_ROWS as usize)
            .collect()
    }

    /// The cell that a formula counts from.
    pub fn cell(&self, text: &str) -> Option<(u32, u32)> {
        let area = self.area(text)?.1;
        Some((area.top, area.left))
    }

    /// The ranges of a chart or a list as Excel has them, with commas between.
    pub fn ranges(&mut self, text: &str) -> Option<String> {
        let mut parts = Vec::new();
        for range in split_ranges(text).take(1_000) {
            parts.push(self.reference(range)?);
        }
        (!parts.is_empty()).then(|| parts.join(","))
    }

    /// A formula with its equal sign and the name of its notation, the way files have it.
    pub fn formula(&mut self, text: &str) -> Option<String> {
        let (notation, text) = text.split_once('=')?;
        // Excel writes what the format has no words for in its own way.
        if notation.trim() == "msoxl:" {
            return checked(text);
        }
        self.expression(text)
    }

    /// A formula without its equal sign.
    pub fn expression(&mut self, text: &str) -> Option<String> {
        let mut out = String::with_capacity(text.len());
        // The functions that are open: where each starts and ends, and its arguments.
        let mut open: Vec<(usize, usize, usize)> = Vec::new();
        let mut braces = 0u32;
        let mut rest = text;
        while let Some(c) = rest.chars().next() {
            let mut used = c.len_utf8();
            match c {
                '"' => {
                    used = rest[1..].find('"')? + 2;
                    out.push_str(&rest[..used]);
                }
                '[' => {
                    used = find_plain(rest, ']', false)? + 1;
                    out.push_str(&self.reference(&rest[1..used - 1])?);
                }
                '#' => {
                    let end = |c: char| {
                        !(c.is_ascii_alphanumeric() || matches!(c, '#' | '/' | '!' | '?'))
                    };
                    used = rest.find(end).unwrap_or(rest.len());
                    out.push_str(&rest[..used]);
                }
                '{' => {
                    braces += 1;
                    out.push(c);
                }
                '}' => {
                    braces = braces.saturating_sub(1);
                    out.push(c);
                }
                ';' => {
                    if braces == 0
                        && let Some(function) = open.last_mut()
                    {
                        function.2 += 1;
                    }
                    out.push(',');
                }
                '|' if braces > 0 => out.push(';'),
                '~' => out.push(','),
                '!' => out.push(' '),
                '(' => {
                    open.push((out.len(), out.len(), 1));
                    out.push(c);
                }
                ')' => {
                    let (start, end, count) = open.pop()?;
                    // With another number of arguments these are functions of their own.
                    if matches!(&out[start..end], "CEILING" | "FLOOR") && count != 2 {
                        out.insert_str(end, ".MATH");
                    }
                    out.push(c);
                }
                _ if c.is_alphabetic() || c == '_' => {
                    let is_part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.');
                    used = rest.find(|c| !is_part(c)).unwrap_or(rest.len());
                    let word = &rest[..used];
                    let after = rest[used..].trim_start();
                    if after.starts_with('(') {
                        let start = out.len();
                        out.push_str(&function_name(word)?);
                        open.push((start, out.len(), 1));
                        out.push('(');
                        used = rest.len() - after.len() + 1;
                    } else {
                        out.push_str(word);
                    }
                }
                _ => out.push(c),
            }
            rest = &rest[used..];
        }
        checked(&out)
    }

    /// Moves a formula that counts from one cell to another.
    pub fn moved(&self, formula: &str, from: (u32, u32), to: (u32, u32)) -> String {
        if from == to {
            return formula.to_owned();
        }
        let step = |to: u32, from: u32| i64::from(to) - i64::from(from);
        wrapping_shift(formula, step(to.0, from.0), step(to.1, from.1))
    }
}

/// The formula in the form files have it, if Excel can read it.
fn checked(formula: &str) -> Option<String> {
    let formula = formula.trim();
    if formula.len() > MAX_FORMULA || parse(formula).is_err() {
        return None;
    }
    Some(to_file(formula, None))
}

fn function_name(word: &str) -> Option<String> {
    let mut name = word.to_ascii_uppercase();
    let mut is_own = false;
    for (prefix, own) in [
        ("COM.MICROSOFT.", false),
        ("LEGACY.", false),
        ("ORG.OPENOFFICE.", true),
        ("ORG.LIBREOFFICE.", true),
    ] {
        if let Some(rest) = name.strip_prefix(prefix) {
            name = rest.to_owned();
            is_own = own;
            break;
        }
    }
    if let Some((_, new)) = RENAMED.iter().find(|(old, _)| *old == name) {
        name = (*new).to_owned();
    }
    let is_unknown = UNKNOWN.contains(&name.as_str()) || is_own && !is_supported(&name);
    (!is_unknown).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formulas_become_the_ones_of_excel() {
        let mut formulas = Formulas::default();
        formulas.renamed.insert("Long".into(), "Short".into());
        for (old, new) in [
            (
                "of:=SUM([.A1:.B1];[$'My Sheet'.C$3])+{1;2|3;4}",
                "SUM(A1:B1,'My Sheet'!C$3)+{1,2;3,4}",
            ),
            ("of:=[$Jan.A1:$Mar.B2]", "Jan:Mar!A1:B2"),
            ("of:=SUM([.A:.A]) & \"a;[b]\"", "SUM(A:A) & \"a;[b]\""),
            ("of:=IF([.A1]=1;;[.#REF!])", "IF(A1=1,,#REF!)"),
            ("of:=[$Long.A1]", "Short!A1"),
            ("of:=COM.MICROSOFT.CONCAT([.A1];1)", "_xlfn.CONCAT(A1,1)"),
            (
                "of:=LEGACY.NORMSDIST(1)+CEILING([.A1];2;1)+CEILING([.A1];2)",
                "NORMSDIST(1)+_xlfn.CEILING.MATH(A1,2,1)+CEILING(A1,2)",
            ),
            (
                "of:=['file:///tmp/a.b/x y.ods'#$'S 1'.$A$1:.B2]*2",
                "'[1]S 1'!$A$1:B2*2",
            ),
            ("msoxl:=SUM(A1:B2)", "SUM(A1:B2)"),
            ("oooc:=[.A1]*2", "A1*2"),
            ("of:=[.A1:.C3]![.B2:.D4]", "A1:C3 B2:D4"),
        ] {
            assert_eq!(formulas.formula(old).as_deref(), Some(new), "{old}");
        }
        assert_eq!(formulas.outside[0].address, "file:///tmp/a.b/x y.ods");
        assert_eq!(formulas.outside[0].sheets, ["S 1"]);
        for bad in [
            "of:=DDE(\"a\";\"b\";\"c\")",
            "of:=ORG.LIBREOFFICE.NOTHING(1)",
            "of:=SUM([.A1]",
            "of:=[A1]",
            "of:=\"open",
            "none",
        ] {
            assert_eq!(formulas.formula(bad), None, "{bad}");
        }
    }

    #[test]
    fn ranges_are_split_and_read() {
        let formulas = Formulas::default();
        let areas = formulas.areas("$'A b'.$A$1:$'A b'.$B$2 Sheet1.C3");
        let names: Vec<String> = areas.iter().map(ToString::to_string).collect();
        assert_eq!(names, ["A1:B2", "C3"]);
        assert_eq!(formulas.cell("Sheet1.B5"), Some((4, 1)));
        assert_eq!(formulas.area("Sheet1.A9999999"), None);
    }
}
