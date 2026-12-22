//! Follows what happens to a table in the formulas that use it: columns that are taken out, and a
//! table that becomes plain cells again.

use super::eval::table_place;
use super::rewrite::{LOST, replace, uses_name};
use super::token::{Corner, Reference, Tok, same_name};
use crate::sheets::model::{Area, Workbook};

/// The sheet and the cells that a part of a table stands for in the cell at `key`.
pub fn table_cells(
    book: &Workbook,
    key: (usize, u32, u32),
    table: &str,
    columns: &str,
) -> Option<(usize, Area)> {
    let place = table_place(book, key, table, columns).ok()?;
    Some((place.sheet, place.area))
}

/// Replaces the parts of a table by what `place` says they are. What it does not know stays.
pub fn plain_table(formula: &str, table: &str, place: impl Fn(&str) -> Option<String>) -> String {
    replace(formula, |tok, _| match tok {
        Tok::Table(name, columns) if same_name(name, table) => place(columns),
        // The name alone is all of its data.
        Tok::Name(None, name) if same_name(name, table) => place("[]"),
        _ => None,
    })
}

/// Marks what a formula takes from a column that is gone as lost.
pub fn lose_column(formula: &str, table: &str, column: &str) -> String {
    if !uses_name(formula, table) {
        return formula.to_owned();
    }
    replace(formula, |tok, _| {
        let Tok::Table(name, columns) = tok else {
            return None;
        };
        let names_it = |columns: &str| {
            let mut part = String::new();
            let mut chars = columns.chars();
            while let Some(c) = chars.next() {
                match c {
                    '\'' => part.extend(chars.next()),
                    '[' => part.clear(),
                    ']' if same_name(part.trim_start_matches('@').trim(), column) => return true,
                    c => part.push(c),
                }
            }
            false
        };
        (same_name(name, table) && names_it(columns)).then(|| LOST.to_owned())
    })
}

/// Makes areas over a column that is about to go one column narrower. `rows` are the rows of the
/// column, and `own_sheet` says whether references without a sheet are to its sheet.
pub fn narrow(formula: &str, sheet: &str, own_sheet: bool, rows: (u32, u32), col: u32) -> String {
    replace(formula, |tok, raw| {
        let Tok::Reference(prefix, reference) = tok else {
            return None;
        };
        let is_here = match prefix {
            Some(prefix) => {
                !prefix.external && prefix.last.is_none() && same_name(&prefix.name, sheet)
            }
            None => own_sheet,
        };
        let area: Area = reference.area();
        let is_inside = area.top >= rows.0 && area.bottom <= rows.1;
        if !is_here
            || !is_inside
            || area.left == area.right
            || !(area.left..=area.right).contains(&col)
        {
            return None;
        }
        // The far side comes closer, or the near side when that is the column that goes.
        let (old, new) = match area.left == col {
            true => (area.left, area.left + 1),
            false => (area.right, area.right - 1),
        };
        let corner = |c: Corner| Corner {
            col: c.col.map(|own| if own == old { new } else { own }),
            ..c
        };
        let new = Reference {
            first: corner(reference.first),
            last: reference.last.map(corner),
        };
        let before = raw.rfind('!').map_or("", |i| &raw[..=i]);
        Some(format!("{before}{new}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_column_that_goes_leaves_its_marks() {
        assert_eq!(
            lose_column(
                "SUM(Costs[Price])+Costs[[#This Row],[Units]]",
                "Costs",
                "price"
            ),
            "SUM(#REF!)+Costs[[#This Row],[Units]]"
        );
        assert_eq!(
            lose_column("SUM(Other[Price])", "Costs", "Price"),
            "SUM(Other[Price])"
        );
        assert_eq!(narrow("SUM(A1:E5)", "Data", true, (0, 4), 2), "SUM(A1:D5)");
        assert_eq!(
            narrow("SUM($C$1:E5)", "Data", true, (0, 4), 2),
            "SUM($D$1:E5)"
        );
        assert_eq!(narrow("SUM(A1:E9)", "Data", true, (0, 4), 2), "SUM(A1:E9)");
    }

    #[test]
    fn a_table_becomes_plain_cells() {
        let place = |columns: &str| (columns == "[Price]").then(|| "$B$2:$B$5".to_owned());
        assert_eq!(
            plain_table("SUM(Costs[Price])*Costs[Tax]", "Costs", place),
            "SUM($B$2:$B$5)*Costs[Tax]"
        );
    }
}
