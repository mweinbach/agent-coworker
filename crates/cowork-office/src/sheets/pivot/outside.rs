//! Data that is not in this workbook. A pivot table can still use the copy that its file has of it,
//! and take new rows from another workbook or text file that somebody chose for it. Nothing here
//! follows an address in a file, or asks a server.

use std::collections::HashMap;

use super::{Pivot, Source};
use crate::sheets::edit::{file_name, split_range};
use crate::sheets::formula::token::same_name;
use crate::sheets::model::{Area, Value, Workbook};
use crate::sheets::numfmt::NumberFormat;
use crate::sheets::package::{Package, Relationship};
use crate::sheets::xml::Element;

/// How the message ends when somebody has to say where the rows are.
pub const WHICH_PLACE: &str = " Say which one with \"source\".";
/// Connections whose names are read from one workbook.
const MAX_CONNECTIONS: usize = 1_000;
/// Days between the two ways in which Excel counts them.
const DAYS_1904: f64 = 1_462.0;

/// The names of the connections by their numbers. What they connect to is of no use here.
pub fn connections(package: &mut Package<'_>, workbook_part: &str) -> HashMap<usize, String> {
    let links = package.relationships(workbook_part).unwrap_or_default();
    let mut own = links.iter();
    let Some(link) = own.find(|l| l.kind == "connections" && !l.external) else {
        return HashMap::new();
    };
    let Ok(Some(doc)) = package.document(&link.target) else {
        return HashMap::new();
    };
    let all = doc.root.all("connection").take(MAX_CONNECTIONS);
    all.filter_map(|c| Some((c.index("id")?, c.attr("name")?)))
        .collect()
}

/// The other workbook that a source names by a link.
pub fn linked(place: &Element, links: &[Relationship], cells: Source) -> Source {
    let id = place.rel_id("id");
    let link = links.iter().find(|l| Some(&l.id) == id.as_ref());
    match link.map(|l| file_name(&l.target)) {
        Some(file) if !file.is_empty() => Source::File {
            file,
            place: match cells {
                Source::Range { .. } | Source::Name(_) => Some(Box::new(cells)),
                _ => None,
            },
        },
        _ => Source::Other("Its data comes from another workbook.".into()),
    }
}

/// Where the rows are in a file that was chosen: at the place that was named, at the one the pivot
/// table had, or on the only sheet with something on it.
pub fn find_rows(
    book: &Workbook,
    wanted: Option<&str>,
    known: &Source,
    file: &str,
) -> Result<Source, String> {
    let has_name = |name: &str| {
        let mut tables = book.sheets.iter().flat_map(|s| &s.tables);
        tables.any(|t| same_name(&t.name, name))
            || book.names.iter().any(|n| same_name(&n.name, name))
    };
    if let Some(text) = wanted.map(str::trim).filter(|t| !t.is_empty()) {
        if has_name(text) {
            return Ok(Source::Name(text.to_owned()));
        }
        let no_place = || {
            format!(
                "There is nothing at \"{text}\" in {file}. Write cells such as \"Data!A1:F40\", a sheet, or the name of a table."
            )
        };
        if let Some(at) = book.sheet_index(text) {
            return whole_sheet(book, at).ok_or_else(no_place);
        }
        let (sheet, address) = split_range(text).map_err(|_| no_place())?;
        let sheet = match sheet {
            Some(name) => book.sheet_index(&name),
            None => filled(book).first().copied(),
        };
        let place = sheet.zip(Area::parse(address));
        let (sheet, area) = place.ok_or_else(no_place)?;
        return Ok(Source::Range {
            sheet: book.sheets[sheet].name.clone(),
            area,
        });
    }
    if let Source::File {
        place: Some(place), ..
    } = known
    {
        let is_there = match &**place {
            Source::Range { sheet, .. } => book.sheet_index(sheet).is_some(),
            Source::Name(name) => has_name(name),
            _ => false,
        };
        if is_there {
            return Ok(Source::clone(place));
        }
    }
    let filled = filled(book);
    match filled[..] {
        [] => Err(format!("{file} is empty.")),
        [only] => whole_sheet(book, only).ok_or_else(|| format!("{file} is empty.")),
        _ => {
            let names = filled.iter().take(20);
            let names: Vec<&str> = names.map(|s| book.sheets[*s].name.as_str()).collect();
            Err(format!(
                "{file} has several sheets with data: {}.{WHICH_PLACE}",
                names.join(", ")
            ))
        }
    }
}

fn filled(book: &Workbook) -> Vec<usize> {
    let has_cells = |s: &usize| book.sheets[*s].used_area().is_some();
    (0..book.sheets.len()).filter(has_cells).collect()
}

fn whole_sheet(book: &Workbook, sheet: usize) -> Option<Source> {
    let own = &book.sheets[sheet];
    // A table knows better where its rows end.
    if let [table] = &own.tables[..] {
        return Some(Source::Name(table.name.clone()));
    }
    Some(Source::Range {
        sheet: own.name.clone(),
        area: own.used_area()?,
    })
}

/// Counts the days of another workbook in the way of this one.
pub fn align_dates(book: &mut Workbook, sheet: usize, area: Area, date1904: bool) {
    if book.date1904 == date1904 {
        return;
    }
    let shift = if date1904 { -DAYS_1904 } else { DAYS_1904 };
    let mut dates = Vec::new();
    for (row, cells) in book.sheets[sheet].rows.range(area.top..=area.bottom) {
        for (col, cell) in cells.cells_in(area.left, area.right) {
            if let Value::Number(day) = cell.value
                && NumberFormat::cached(&book.style(cell.style).number_format).is_date()
            {
                dates.push((row, *col, day + shift));
            }
        }
    }
    for (row, col, day) in dates {
        book.sheets[sheet].cell_mut(row, col).value = Value::Number(day);
    }
    book.date1904 = date1904;
}

/// Refuses a file without a column that the pivot table shows. It is most likely the wrong file.
pub fn check_fields(
    pivots: &[&Pivot],
    has: impl Fn(&str) -> bool,
    file: &str,
) -> Result<(), String> {
    for pivot in pivots {
        for (at, field) in pivot.cache.fields.iter().enumerate() {
            let is_used = pivot.is_on_axis(at) || pivot.data.iter().any(|d| d.field == at);
            let base = field.group.as_ref().map_or(at, |g| g.base);
            let stored = pivot.cache.fields.get(base).filter(|f| f.is_stored);
            if let Some(stored) = stored.filter(|f| is_used && !has(&f.name)) {
                return Err(format!(
                    "{file} has no column \"{}\", which the pivot table \"{}\" uses. Choose the file with its data.",
                    stored.name, pivot.name
                ));
            }
        }
    }
    Ok(())
}
