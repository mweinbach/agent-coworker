//! Data put together from several ranges ("multiple consolidation ranges"). Every cell with a number
//! becomes a record with the heading of its row and of its column, and with the pages of its range.

use std::sync::Arc;

use super::cache::source_area;
use super::{Cache, MAX_CACHED_VALUES, MAX_RECORDS, Source};
use crate::sheets::model::{Area, FileKind, Sheet, Value, Workbook};
use crate::sheets::xml::Element;

/// Ranges and pages read from one file.
const MAX_PARTS: usize = 1_000;
const MAX_PAGES: usize = 4;
const NAMES: [&str; 3] = ["Row", "Column", "Value"];
/// The sheet that the records are gathered on.
const SHEET: &str = "Data";

/// One of the ranges, with the item it has in each page field.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    /// Cells or a name in this workbook.
    pub place: Source,
    pub pages: Vec<Option<String>>,
}

/// Reads the ranges. None when one of them is not in this workbook any more.
pub fn read(source: &Element, place: impl Fn(&Element) -> Source) -> Option<Vec<Part>> {
    let own = source.child("consolidation")?;
    let pages: Vec<Vec<String>> = own
        .child("pages")
        .into_iter()
        .flat_map(|l| l.all("page"))
        .take(MAX_PAGES)
        .map(|page| {
            let items = page.all("pageItem").take(MAX_PARTS);
            items.map(|i| i.attr("name").unwrap_or_default()).collect()
        })
        .collect();
    let mut parts = Vec::new();
    for set in own.child("rangeSets")?.all("rangeSet") {
        let place = place(set);
        if !matches!(place, Source::Range { .. } | Source::Name(_)) || parts.len() == MAX_PARTS {
            return None;
        }
        let item = |(at, names): (usize, &Vec<String>)| {
            let number = set.index(&format!("i{}", at + 1))?;
            names.get(number).cloned()
        };
        parts.push(Part {
            place,
            pages: pages.iter().enumerate().map(item).collect(),
        });
    }
    (!parts.is_empty()).then_some(parts)
}

/// The records of all ranges as the rows of a sheet, and where they are on it.
pub fn gather(
    book: &Workbook,
    parts: &[Part],
    cache: &Cache,
) -> Result<(Workbook, Source), String> {
    let pages = parts.iter().map(|p| p.pages.len()).max().unwrap_or(0);
    let count = NAMES.len() + pages;
    let mut sheet = Sheet {
        name: SHEET.into(),
        ..Sheet::default()
    };
    let mut known = cache.fields.iter().filter(|f| f.is_stored).map(|f| &f.name);
    for col in 0..count {
        let name: Arc<str> = match (known.next(), NAMES.get(col)) {
            (Some(name), _) => name.clone(),
            (None, Some(name)) => (*name).into(),
            (None, None) => format!("Page{}", col - NAMES.len() + 1).into(),
        };
        sheet.cell_mut(0, col as u32).value = Value::Text(name);
    }
    let mut last = 0;
    for part in parts {
        let (from, area) = source_area(book, &part.place)?;
        let own = &book.sheets[from];
        let cells = u64::from(area.rows() - 1) * u64::from(area.cols() - 1);
        if cells == 0 {
            return Err(format!(
                "The data in {}!{area} needs a row and a column of headings, and values next to them.",
                own.name
            ));
        }
        let all = u64::from(last) + cells;
        if all > MAX_RECORDS as u64 || all * count as u64 > MAX_CACHED_VALUES as u64 {
            return Err("The data of the pivot table is too large to work out here.".into());
        }
        for row in area.top + 1..=area.bottom {
            for col in area.left + 1..=area.right {
                last += 1;
                let places = [(row, area.left), (area.top, col), (row, col)];
                for (to, (row, col)) in places.into_iter().enumerate() {
                    if let Some(cell) = own.cell(row, col) {
                        let new = sheet.cell_mut(last, to as u32);
                        new.value = cell.value.clone();
                        new.style = cell.style;
                    }
                }
                for (at, page) in part.pages.iter().enumerate() {
                    if let Some(page) = page {
                        let to = (NAMES.len() + at) as u32;
                        sheet.cell_mut(last, to).value = Value::Text(page.as_str().into());
                    }
                }
            }
        }
    }
    let mut gathered = Workbook::new(FileKind::Xlsx);
    gathered.date1904 = book.date1904;
    gathered.styles.clone_from(&book.styles);
    gathered.sheets.push(sheet);
    let source = Source::Range {
        sheet: SHEET.into(),
        area: Area::new((0, 0), (last, count as u32 - 1)),
    };
    Ok((gathered, source))
}
