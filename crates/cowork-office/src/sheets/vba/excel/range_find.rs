//! Looks for cells by their content or their kind.

use super::super::book::Written;
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::range_edit::visible_rows;
use super::{By, Range};
use crate::sheets::model::{self, Area, Cell, Sheet, Validation};

const VALUES: i32 = -4163;
const FORMULAS: i32 = -4123;
/// Areas that a list of special cells may have.
const MAX_AREAS: usize = 100_000;

/// Text with `*` for any text and `?` for any character. A `~` takes their meaning away.
#[derive(Debug, Clone)]
pub struct Pattern {
    parts: Vec<Part>,
    ignores_case: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Part {
    Char(char),
    One,
    Many,
}

fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

impl Pattern {
    pub fn new(text: &str, ignores_case: bool) -> Res<Self> {
        let mut parts = Vec::new();
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            parts.push(match c {
                '*' if parts.last() == Some(&Part::Many) => continue,
                '*' => Part::Many,
                '?' => Part::One,
                '~' => match chars.next_if(|c| matches!(c, '*' | '?' | '~')) {
                    Some(c) => Part::Char(c),
                    None => Part::Char('~'),
                },
                c => Part::Char(if ignores_case { fold(c) } else { c }),
            });
        }
        if parts.len() > 255 {
            return Err(Fault::excel(
                "The text to look for is longer than 255 characters.",
            ));
        }
        Ok(Self {
            parts,
            ignores_case,
        })
    }

    fn chars(&self, text: &str) -> Vec<char> {
        text.chars()
            .map(|c| if self.ignores_case { fold(c) } else { c })
            .collect()
    }

    pub fn is_whole(&self, text: &str) -> bool {
        self.ends(&self.chars(text), 0)
            .last()
            .copied()
            .unwrap_or(false)
    }

    /// The places where a match that starts at `from` can end, counted from there.
    fn ends(&self, text: &[char], from: usize) -> Vec<bool> {
        let text = &text[from..];
        let mut here = vec![false; text.len() + 1];
        here[0] = true;
        for part in &self.parts {
            let mut next = vec![false; text.len() + 1];
            let mut reached = false;
            for at in 0..=text.len() {
                match part {
                    Part::Many => {
                        reached |= here[at];
                        next[at] = reached;
                    }
                    Part::One => next[at] = at > 0 && here[at - 1],
                    Part::Char(c) => next[at] = at > 0 && here[at - 1] && text[at - 1] == *c,
                }
            }
            here = next;
        }
        here
    }

    /// The first match in a text: where it starts and how many characters it has.
    fn find(&self, text: &[char], from: usize) -> Option<(usize, usize)> {
        let first = match self.parts.first()? {
            Part::Char(c) => Some(*c),
            _ => None,
        };
        (from..=text.len()).find_map(|start| {
            if first.is_some() && text.get(start).copied() != first {
                return None;
            }
            let end = self.ends(text, start).iter().rposition(|e| *e)?;
            (end > 0).then_some((start, end))
        })
    }

    pub fn is_in(&self, text: &str) -> bool {
        self.find(&self.chars(text), 0).is_some()
    }
}

/// What the last search looked for, so that it can go on.
#[derive(Debug, Clone)]
pub struct Search {
    range: Range,
    pattern: Pattern,
    /// A date is found by its value, however it is shown.
    date: Option<f64>,
    looks_in: i32,
    is_whole: bool,
    by_columns: bool,
    is_backward: bool,
}

impl Machine<'_> {
    pub(super) fn find(&mut self, range: &Range, name: &str, args: &Args) -> Res {
        let known = self.excel.last_find.clone();
        let (search, after) = if name == "find" {
            let [
                what,
                after,
                looks_in,
                looks_at,
                order,
                direction,
                case,
                _,
                _,
            ] = args.bind([
                "what",
                "after",
                "lookin",
                "lookat",
                "searchorder",
                "searchdirection",
                "matchcase",
                "matchbyte",
                "searchformat",
            ])?;
            let what = self.plain(what)?;
            // What is not said is as in the last search, as in Excel.
            let looks_in = self.long(&looks_in, known.as_ref().map_or(FORMULAS, |k| k.looks_in))?;
            let default = if known.as_ref().is_some_and(|k| k.is_whole) {
                1
            } else {
                2
            };
            let search = Search {
                range: range.clone(),
                pattern: Pattern::new(&self.text(&what)?, !self.truth(&case, false)?)?,
                date: match what {
                    Value::Date(date) => Some(date),
                    _ => None,
                },
                looks_in,
                is_whole: self.long(&looks_at, default)? == 1,
                by_columns: self.long(&order, 1)? == 2,
                is_backward: self.long(&direction, 1)? == 2,
            };
            (search, after)
        } else {
            let [after] = args.bind(["after"])?;
            let mut search =
                known.ok_or_else(|| Fault::excel("Look for something first (Range.Find)."))?;
            search.range = range.clone();
            search.is_backward = name == "findprevious";
            (search, after)
        };
        let after = match &after {
            Value::Missing => range.first().map(|a| (a.top, a.left))?,
            after => {
                let area = self.range_argument(after)?.first()?;
                (area.top, area.left)
            }
        };
        let found = self.matches(&search)?;
        let key = |(row, col): (u32, u32)| {
            if search.by_columns {
                (col, row)
            } else {
                (row, col)
            }
        };
        // The search goes on behind a cell, starts over at the end, and looks at that cell last.
        let next = if search.is_backward {
            found
                .iter()
                .rev()
                .find(|c| key(**c) < key(after))
                .or(found.last())
        } else {
            found
                .iter()
                .find(|c| key(**c) > key(after))
                .or(found.first())
        };
        let next = next.copied();
        self.excel.last_find = Some(search);
        Ok(match next {
            Some((row, col)) => self.excel.cells(range.sheet, Area::cell(row, col)),
            None => Value::Nothing,
        })
    }

    /// The cells that fit, in the order of the search.
    fn matches(&mut self, search: &Search) -> Res<Vec<(u32, u32)>> {
        self.excel.book.calculate();
        let areas = search.range.all()?;
        let book = &self.excel.book;
        let sheet = book.sheet(search.range.sheet)?;
        let mut found = Vec::new();
        let mut count = 0;
        for area in areas {
            for (row, data) in sheet.rows.range(area.top..=area.bottom) {
                for (col, cell) in data.cells_in(area.left, area.right) {
                    count += 1;
                    if !cell.has_content() {
                        continue;
                    }
                    let fits = match (search.date, &cell.value) {
                        (Some(date), model::Value::Number(number)) => *number == date,
                        (Some(_), _) => false,
                        _ => {
                            let text = match search.looks_in {
                                VALUES => book.model.shown(cell).text,
                                _ => book.model.input(cell),
                            };
                            if search.is_whole {
                                search.pattern.is_whole(&text)
                            } else {
                                search.pattern.is_in(&text)
                            }
                        }
                    };
                    if fits {
                        found.push((row, *col));
                    }
                }
            }
        }
        found.sort_unstable_by_key(|(row, col)| {
            if search.by_columns {
                (*col, *row)
            } else {
                (*row, *col)
            }
        });
        found.dedup();
        self.charge_steps(count * 4)?;
        Ok(found)
    }

    pub(super) fn replace(&mut self, range: &Range, args: &Args) -> Res {
        let [what, new, looks_at, _, case, ..] = args.bind([
            "what",
            "replacement",
            "lookat",
            "searchorder",
            "matchcase",
            "matchbyte",
            "searchformat",
            "replaceformat",
        ])?;
        let what = self.text(&what)?;
        let new = self.text(&new)?;
        let default = if self.excel.last_find.as_ref().is_some_and(|k| k.is_whole) {
            1
        } else {
            2
        };
        let search = Search {
            range: range.clone(),
            pattern: Pattern::new(&what, !self.truth(&case, false)?)?,
            date: None,
            looks_in: FORMULAS,
            is_whole: self.long(&looks_at, default)? == 1,
            by_columns: false,
            is_backward: false,
        };
        for (row, col) in self.matches(&search)? {
            self.tick()?;
            let book = &self.excel.book;
            let Some(cell) = book.sheet(range.sheet)?.cell(row, col) else {
                continue;
            };
            let old = book.model.input(cell);
            let text = if search.is_whole {
                new.clone()
            } else {
                replaced(&search.pattern, &old, &new)
            };
            self.excel
                .book
                .write(range.sheet, row, col, Written::Typed(text))?;
        }
        Ok(Value::Bool(true))
    }

    pub(super) fn special_cells(&mut self, range: &Range, args: &Args) -> Res {
        let [kind, value] = args.bind(["type", "value"])?;
        let kind = self.long(&kind, 0)?;
        // Numbers 1, text 2, logical values 4, and errors 16.
        let wanted = self.long(&value, 23)?;
        let id = range.sheet;
        self.excel.book.calculate();
        let sheet = self.excel.book.sheet(id)?;
        let used = sheet.stored_area();
        if kind == 11 {
            let last = used.unwrap_or(Area::cell(0, 0));
            return Ok(self.excel.cells(id, Area::cell(last.bottom, last.right)));
        }
        let own = range.all()?;
        // From one cell, the whole sheet is searched.
        let own = if own.len() == 1 && own[0].cells() == 1 {
            used.into_iter().collect()
        } else {
            own
        };
        let mut areas = Vec::new();
        let mut count = 0;
        if kind == 12 {
            areas = visible_rows(sheet, &own);
            areas = areas
                .into_iter()
                .flat_map(|a| visible_columns(sheet, a))
                .collect();
        } else {
            let first = range.first()?;
            let fits = special(sheet, kind, wanted, (first.top, first.left))?;
            for area in own.iter().filter_map(|a| a.intersect(used?)) {
                count += area.cells();
                if count > super::super::book::MAX_WRITE * 4 {
                    return Err(Fault::excel(
                        "The range has too many cells to look through.",
                    ));
                }
                for row in area.top..=area.bottom {
                    let mut run: Option<Area> = None;
                    for col in area.left..=area.right {
                        if fits(row, col, sheet.cell(row, col)) {
                            run = Some(
                                run.map_or(Area::cell(row, col), |r| Area { right: col, ..r }),
                            );
                        } else if let Some(run) = run.take() {
                            join(&mut areas, run);
                        }
                    }
                    if let Some(run) = run {
                        join(&mut areas, run);
                    }
                }
                if areas.len() > MAX_AREAS {
                    return Err(Fault::excel("The cells are in too many places."));
                }
            }
        }
        self.charge_steps(count as usize / 4)?;
        if areas.is_empty() {
            return Err(Fault::excel("No cells were found."));
        }
        Ok(self.excel.range(id, areas, By::Cells))
    }
}

/// Replaces every match in a text.
fn replaced(pattern: &Pattern, text: &str, new: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let folded = pattern.chars(text);
    let mut out = String::new();
    let mut at = 0;
    while let Some((start, count)) = pattern.find(&folded, at) {
        out.extend(&chars[at..start]);
        out.push_str(new);
        at = start + count;
    }
    out.extend(&chars[at..]);
    out
}

/// Adds cells of a row to the area above when both have the same columns.
fn join(areas: &mut Vec<Area>, run: Area) {
    // The row above can have several parts, which are the last ones in the list.
    let above = areas
        .iter_mut()
        .rev()
        .take(50)
        .find(|a| a.bottom + 1 == run.top && (a.left, a.right) == (run.left, run.right));
    match above {
        Some(above) => above.bottom = run.bottom,
        None => areas.push(run),
    }
}

fn visible_columns(sheet: &Sheet, area: Area) -> Vec<Area> {
    let mut out = Vec::new();
    let mut start = area.left;
    let mut hidden: Vec<(u32, u32)> = sheet
        .columns
        .iter()
        .filter(|c| c.hidden)
        .map(|c| (c.first, c.last))
        .collect();
    hidden.sort_unstable();
    for (first, last) in hidden {
        if last < start || first > area.right {
            continue;
        }
        if first > start {
            out.push(Area {
                left: start,
                right: first - 1,
                ..area
            });
        }
        start = last + 1;
    }
    if start <= area.right {
        out.push(Area {
            left: start,
            ..area
        });
    }
    out
}

type Fits<'a> = Box<dyn Fn(u32, u32, Option<&Cell>) -> bool + 'a>;

/// Which cells are of a kind of SpecialCells.
fn special(sheet: &Sheet, kind: i32, wanted: i32, first: (u32, u32)) -> Res<Fits<'_>> {
    let is_wanted = move |cell: &Cell| {
        let bit = match cell.value {
            model::Value::Empty => 0,
            model::Value::Number(_) => 1,
            model::Value::Text(_) => 2,
            model::Value::Bool(_) => 4,
            model::Value::Error(_) => 16,
        };
        wanted & bit != 0
    };
    Ok(match kind {
        2 => Box::new(move |_, _, cell| cell.is_some_and(|c| c.formula.is_none() && is_wanted(c))),
        -4123 => {
            Box::new(move |_, _, cell| cell.is_some_and(|c| c.formula.is_some() && is_wanted(c)))
        }
        4 => Box::new(|_, _, cell| cell.is_none_or(|c| !c.has_content())),
        -4144 => {
            Box::new(|row, col, _| sheet.comments.iter().any(|c| (c.row, c.col) == (row, col)))
        }
        -4174 => Box::new(|row, col, _| {
            sheet
                .validations
                .iter()
                .any(|v| v.areas.iter().any(|a| a.contains(row, col)))
        }),
        -4172 => Box::new(|row, col, _| {
            sheet
                .conditional
                .iter()
                .any(|v| v.areas.iter().any(|a| a.contains(row, col)))
        }),
        // The same rules as the first cell has.
        -4175 => {
            let covers =
                |areas: &[Area], at: (u32, u32)| areas.iter().any(|a| a.contains(at.0, at.1));
            let own: Vec<&Validation> = sheet
                .validations
                .iter()
                .filter(|v| covers(&v.areas, first))
                .collect();
            Box::new(move |row, col, _| own.iter().any(|v| covers(&v.areas, (row, col))))
        }
        -4173 => {
            let rules = |at: (u32, u32)| {
                let covers = move |areas: &[Area]| areas.iter().any(|a| a.contains(at.0, at.1));
                let all = sheet.conditional.iter().enumerate();
                all.filter(move |(_, v)| covers(&v.areas)).map(|(i, _)| i)
            };
            let own: Vec<usize> = rules(first).collect();
            Box::new(move |row, col, _| {
                !own.is_empty() && rules((row, col)).eq(own.iter().copied())
            })
        }
        _ => return Err(Fault::excel("Cells of this kind cannot be found here.")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_find_text_with_wildcards() {
        let find = |pattern: &str, text: &str| {
            let pattern = Pattern::new(pattern, true).unwrap();
            (pattern.is_whole(text), pattern.is_in(text))
        };
        assert_eq!(find("north", "North"), (true, true));
        assert_eq!(find("nor*", "North"), (true, true));
        assert_eq!(find("o?t", "North"), (false, true));
        assert_eq!(find("5~*", "5*"), (true, true));
        assert_eq!(find("5~*", "55"), (false, false));
        let pattern = Pattern::new("(*)", true).unwrap();
        assert_eq!(replaced(&pattern, "a (b) c", "-"), "a - c");
        assert_eq!(
            replaced(&Pattern::new("a", true).unwrap(), "Banana", "o"),
            "Bonono"
        );
    }
}
