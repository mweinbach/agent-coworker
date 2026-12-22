//! Reading and changing pivot tables from other code, such as macros.
//!
//! **Reading:** [`all`] and [`find`] give the pivot tables of a workbook. A [`Pivot`] says where
//! it is ([`Pivot::frame`], [`Pivot::contains`]), which fields it has in its rows, columns, filters, and values, and
//! which items are hidden. Fields and items are numbers there; [`Pivot::field_name`],
//! [`Pivot::item_name`], and [`Pivot::field`] translate them. [`value_cell`] finds the cell of a value,
//! as GETPIVOTDATA does. [`Pivot::why_fixed`] gives the reason when a layout cannot be changed, and
//! [`Source::why_unread`] when the data cannot be read again without another file.
//!
//! **Changing:** A [`Wish`] says what should be different. What it leaves out stays as it is. In a
//! file, it is part of the operations `create_pivot` and `change_pivot`, which calculate the pivot
//! table and write its cells. `refresh_pivot` reads the data again, and `delete_pivot` removes it.
//! [`apply`] only changes the layout in memory. It checks the same rules, so that several changes can
//! be collected before one operation makes them.
//!
//! **Slicers and timelines:** `Workbook` keeps them with the drawings of their sheets, as
//! [`crate::sheets::slicers::Slicer`]. The operations are `add_slicer`, `change_slicer`, and `slice`,
//! and `delete_drawing` removes one.
//!
//! All operations are described in `skills/spreadsheets/references/operations.md`.
//! The test at the end of this file is an example of both.

use std::sync::Arc;

pub use super::change::{
    Collapsed, FieldWish, FullValue, GroupSize, GroupWish, Label, Subtotals, VALUES_NAME,
    ValueWish, Wish, apply,
};
pub use super::filter::{FilterWish, FilterWishes, Period};
pub use super::find::value_cell;
pub use super::{
    Axis, BaseItem, Cache, CacheField, Compare, DataField, Filter, FilterKind, Frame, Function,
    Item, Order, Page, Pivot, PivotField, PivotItem, ShowAs, Source,
};
use crate::sheets::formula::token::same_name;
use crate::sheets::model::Workbook;

/// All pivot tables with the numbers of their sheets.
pub fn all(book: &Workbook) -> impl Iterator<Item = (usize, &Arc<Pivot>)> {
    let sheets = book.sheets.iter().enumerate();
    sheets.flat_map(|(at, sheet)| sheet.pivots.iter().map(move |pivot| (at, pivot)))
}

/// The pivot table with a name, and the number of its sheet. Several sheets can have one with the
/// same name.
pub fn find(
    book: &Workbook,
    name: &str,
    sheet: Option<usize>,
) -> Result<(usize, Arc<Pivot>), String> {
    let mut found =
        all(book).filter(|(i, p)| same_name(&p.name, name) && sheet.is_none_or(|s| s == *i));
    let Some((at, pivot)) = found.next() else {
        let names: Vec<String> = all(book)
            .take(40)
            .map(|(i, p)| format!("\"{}\" on \"{}\"", p.name, book.sheets[i].name))
            .collect();
        return Err(if names.is_empty() {
            "The workbook has no pivot tables.".into()
        } else {
            format!(
                "There is no pivot table \"{name}\" there. There are {}.",
                names.join(", ")
            )
        });
    };
    if found.next().is_some() {
        return Err(format!(
            "Several pivot tables have the name \"{name}\". Say which sheet with \"sheet\"."
        ));
    }
    Ok((at, pivot.clone()))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::sheets::edit::parse_ops;
    use crate::sheets::session::OpenFile;
    use crate::sheets::write::blank_xlsx;

    #[test]
    fn a_pivot_table_is_read_tried_out_and_changed() {
        let blank = blank_xlsx(&["Data".to_owned(), "Sums".to_owned()]).unwrap();
        let file = OpenFile::read(blank.into(), "sales.xlsx").unwrap();
        let edit = |file: &OpenFile, ops| file.edit(&parse_ops(&ops).unwrap()).unwrap().file;
        let file = edit(
            &file,
            json!([
                {"op": "set", "range": "Data!A1", "values": [["Region", "Sales"], ["East", 1], ["West", 2]]},
                {"op": "create_pivot", "source": "Data!A1:B3", "at": "Sums!A1", "name": "Sales",
                    "rows": ["Region"], "values": ["Sales"]}
            ]),
        );

        // What it shows.
        let (sheet, pivot) = find(file.book(), "Sales", None).unwrap();
        assert_eq!(sheet, 1);
        assert_eq!(pivot.frame().whole().to_string(), "A1:B4");
        let region = pivot.field("Region").unwrap();
        let items = pivot.fields[region].items.iter();
        let names: Vec<String> = items.map(|i| pivot.item_name(region, i)).collect();
        assert_eq!(names, ["East", "West"]);

        // A change that is only tried out.
        let hide = json!({"Region": {"hide": ["East"]}});
        let wish: Wish = serde_json::from_value(json!({"fields": hide})).unwrap();
        let mut draft = Pivot::clone(&pivot);
        apply(&mut draft, &wish).unwrap();
        assert!(draft.fields[region].items[0].hidden);

        // The same change in the file.
        let op = json!([{"op": "change_pivot", "name": "Sales", "fields": hide}]);
        let file = edit(&file, op);
        let (_, pivot) = find(file.book(), "Sales", None).unwrap();
        assert_eq!(pivot.frame().whole().to_string(), "A1:B3");
        assert_eq!(all(file.book()).count(), 1);
    }
}
