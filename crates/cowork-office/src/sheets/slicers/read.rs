//! Reads the parts of slicers and timelines, and finds what they filter.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::{
    Buttons, Choice, Face, Level, MAX_COLUMNS, MAX_SLICERS, PivotName, ROW_HEIGHT, Slicer, Targets,
    Timeline,
};
use crate::sheets::formula::token::same_name;
use crate::sheets::model::{DrawingKind, Value, Workbook};
use crate::sheets::package::Package;
use crate::sheets::pivot::read::serial;
use crate::sheets::pivot::{MAX_ITEMS, Pivot};
use crate::sheets::read_cells::unescape_text;
use crate::sheets::table_filter::{self, ColumnRule};
use crate::sheets::xml::Element;

const EMU_PER_POINT: f64 = 12_700.0;
const NO_DATA: &str = "Its pivot table or table is no longer in the workbook.";
const DATA_MODEL: &str = "It filters a data model or an OLAP cube, which only Excel can calculate.";

/// The settings that newer versions keep in an extension with this element inside.
pub fn extension<'a>(e: &'a Element, name: &'a str) -> Option<&'a Element> {
    let list = e.child("extLst")?;
    list.all("ext").find_map(|ext| ext.child(name))
}

fn text(e: &Element, name: &str) -> Option<String> {
    e.attr(name).map(unescape_text)
}

/// The numbers that slicers use for the sheets of a workbook, with their names.
pub fn sheet_ids(workbook: &Element) -> HashMap<String, String> {
    let sheets = workbook.child("sheets").into_iter();
    let sheets = sheets.flat_map(|l| l.all("sheet"));
    sheets
        .filter_map(|e| Some((e.attr("sheetId")?, e.attr("name")?)))
        .collect()
}

/// A slicer or timeline as one of the parts of the workbook describes it.
#[derive(Clone)]
struct CacheEntry {
    part: String,
    field: String,
    targets: Targets,
    face: Face,
    obstacle: Option<String>,
}

/// The pivot tables that a cache names, as places in the workbook.
fn pivots_of(
    root: &Element,
    ids: &HashMap<String, String>,
    book: &Workbook,
) -> Vec<(usize, usize)> {
    let list = root.child("pivotTables").into_iter();
    let names = list.flat_map(|l| l.all("pivotTable")).take(MAX_SLICERS);
    names
        .filter_map(|e| {
            let sheet = book.sheet_index(ids.get(&e.attr("tabId")?)?)?;
            let name = text(e, "name")?;
            let mut pivots = book.sheets[sheet].pivots.iter();
            let at = pivots.position(|p| same_name(&p.name, &name))?;
            Some((sheet, at))
        })
        .collect()
}

/// Puts choices with data first or leaves the others out, as the slicer wants it.
fn arrange(items: &mut Vec<Choice>, cross_filter: Option<&str>, hides_empty: bool) {
    match cross_filter {
        Some("none") => items.iter_mut().for_each(|i| i.empty = false),
        Some("showItemsWithNoData") => {}
        _ => items.sort_by_key(|i| i.empty),
    }
    if hides_empty {
        items.retain(|i| !i.empty);
    }
}

fn buttons(items: Vec<Choice>) -> Face {
    Face::Buttons(Buttons {
        columns: 1,
        row_height: ROW_HEIGHT,
        items,
    })
}

fn pivot_choices(list: &Element, pivot: &Pivot, field: usize) -> Vec<Choice> {
    let own = &pivot.fields[field].items;
    let places: HashMap<u32, usize> = own.iter().enumerate().map(|(at, i)| (i.item, at)).collect();
    let count = pivot.cache.fields[field].shown_items().len();
    list.all("i")
        .take(MAX_ITEMS)
        .filter_map(|e| {
            let number = e.index("x").filter(|x| *x < count)? as u32;
            let known = places.get(&number).map(|at| own[*at].clone());
            let item = known.unwrap_or_else(|| crate::sheets::pivot::PivotItem::new(number));
            Some(Choice {
                text: pivot.item_name(field, &item),
                chosen: e.flag("s", false),
                empty: e.flag("nd", false),
            })
        })
        .collect()
}

/// The buttons of a slicer on a data model, which come with their names.
fn model_choices(data: &Element) -> Vec<Choice> {
    let chosen: HashSet<String> = data
        .child("selections")
        .into_iter()
        .flat_map(|s| s.all("selection"))
        .filter_map(|s| s.attr("n"))
        .take(MAX_ITEMS)
        .collect();
    let levels = data.child("levels").into_iter();
    let filled = levels
        .flat_map(|l| l.all("level"))
        .filter(|l| l.child("ranges").is_some())
        .last();
    let ranges = filled.and_then(|l| l.child("ranges")).into_iter();
    let items = ranges.flat_map(|r| r.all("range")).flat_map(|r| r.all("i"));
    let items: Vec<(String, Choice)> = items
        .take(MAX_ITEMS)
        .map(|e| {
            let name = e.attr("n").unwrap_or_default();
            let choice = Choice {
                text: text(e, "c").unwrap_or_else(|| name.clone()),
                chosen: chosen.contains(&name),
                empty: e.flag("nd", false),
            };
            (name, choice)
        })
        .collect();
    // The top of the hierarchy stands for all of them.
    let has_all = !items.iter().any(|i| i.1.chosen);
    let all = items.into_iter().map(|(_, choice)| Choice {
        chosen: choice.chosen || has_all,
        ..choice
    });
    all.collect()
}

/// One value of a column of a table.
struct Entry {
    choice: Choice,
    number: Option<f64>,
}

/// The values in a column of a table, and which of them its filters let through.
fn table_choices(book: &Workbook, sheet: usize, table: usize, column: usize) -> Vec<Choice> {
    let sheet = &book.sheets[sheet];
    let table = &sheet.tables[table];
    let Some(data) = table.data_area() else {
        return Vec::new();
    };
    let has_data = table_filter::passing(book, sheet, table, Some(column));
    let own = table.filters.iter().find(|f| f.column == column);
    let mut only = table.clone();
    only.filters = own.cloned().into_iter().collect();
    let chosen = table_filter::passing(book, sheet, &only, None);
    let col = data.left + column as u32;
    let mut places: HashMap<String, usize> = HashMap::new();
    let mut entries: Vec<Entry> = Vec::new();
    for (at, row) in (data.top..=data.bottom).enumerate() {
        let cell = sheet.cell(row, col);
        let text = table_filter::shown(book, cell);
        let at_entry = *places.entry(text.to_lowercase()).or_insert_with(|| {
            entries.push(Entry {
                choice: Choice {
                    text,
                    chosen: false,
                    empty: true,
                },
                number: cell.and_then(|c| match c.value {
                    Value::Number(v) => Some(v),
                    _ => None,
                }),
            });
            entries.len() - 1
        });
        let choice = &mut entries[at_entry].choice;
        choice.chosen |= chosen[at];
        choice.empty &= !has_data[at];
    }
    entries.sort_by(|a, b| {
        let class = |e: &Entry| (e.choice.text.is_empty(), e.number.is_none());
        let by_number = a.number.unwrap_or(0.0).total_cmp(&b.number.unwrap_or(0.0));
        let lower = |e: &Entry| e.choice.text.to_lowercase();
        class(a)
            .cmp(&class(b))
            .then(by_number)
            .then_with(|| lower(a).cmp(&lower(b)))
    });
    let named = |e: Entry| {
        let mut choice = e.choice;
        if choice.text.is_empty() {
            choice.text = "(blank)".into();
        }
        choice
    };
    entries.into_iter().map(named).collect()
}

fn slicer_cache(
    root: &Element,
    part: &str,
    ids: &HashMap<String, String>,
    book: &mut Workbook,
) -> CacheEntry {
    let field = text(root, "sourceName").unwrap_or_default();
    let mut entry = CacheEntry {
        part: part.to_owned(),
        field,
        targets: Targets::None,
        face: buttons(Vec::new()),
        obstacle: Some(NO_DATA.into()),
    };
    let hides_empty = extension(root, "slicerCacheHideItemsWithNoData").is_some();
    if let Some(own) = extension(root, "tableSlicerCache") {
        let find = |id: usize| {
            book.sheets.iter().enumerate().find_map(|(sheet, s)| {
                let at = s.tables.iter().position(|t| t.id == id)?;
                Some((sheet, at))
            })
        };
        let place = own.index("tableId").and_then(find);
        let column = place.and_then(|(sheet, table)| {
            let id = own.index("column")?;
            let table = &book.sheets[sheet].tables[table];
            table.column_ids.iter().position(|c| *c == id)
        });
        let (Some((sheet, table)), Some(column)) = (place, column) else {
            return entry;
        };
        let mut items = table_choices(book, sheet, table, column);
        if own.attr("sortOrder").as_deref() == Some("descending") {
            items.reverse();
        }
        arrange(&mut items, own.attr("crossFilter").as_deref(), hides_empty);
        entry.face = buttons(items);
        let table = &book.sheets[sheet].tables[table];
        entry.field = table.columns.get(column).cloned().unwrap_or(entry.field);
        entry.targets = Targets::Table(table.name.clone());
        let mut others = table.filters.iter();
        entry.obstacle = others.any(|f| f.rule == ColumnRule::Other).then(|| {
            "The table has a filter by rank, color, or date that only Excel can work out.".into()
        });
        return entry;
    }
    let data = root.child("data");
    if let Some(model) = data.and_then(|d| d.child("olap")) {
        let mut items = model_choices(model);
        arrange(
            &mut items,
            model.attr("crossFilter").as_deref(),
            hides_empty,
        );
        entry.face = buttons(items);
        entry.obstacle = Some(DATA_MODEL.into());
        return entry;
    }
    let places = pivots_of(root, ids, book);
    let tabular = data.and_then(|d| d.child("tabular"));
    let (Some(field), Some(tabular)) = (connect(&mut entry, &places, book), tabular) else {
        return entry;
    };
    let (sheet, at) = places[0];
    let list = tabular.child("items");
    let pivot = &book.sheets[sheet].pivots[at];
    let mut items = list.map_or_else(Vec::new, |l| pivot_choices(l, pivot, field));
    let cross = tabular.attr("crossFilter");
    arrange(&mut items, cross.as_deref(), hides_empty);
    entry.face = buttons(items);
    entry
}

/// Notes the pivot tables in the entry, and in them that something filters by the field. Returns
/// the number of the field.
fn connect(
    entry: &mut CacheEntry,
    places: &[(usize, usize)],
    book: &mut Workbook,
) -> Option<usize> {
    let mut names = Vec::new();
    let mut found = None;
    for (sheet, at) in places {
        let sheet = &mut book.sheets[*sheet];
        let pivot = &mut sheet.pivots[*at];
        names.push(PivotName {
            sheet: sheet.name.clone(),
            name: pivot.name.clone(),
        });
        let Some(field) = pivot.cache.field(&entry.field) else {
            continue;
        };
        found = found.or(Some(field));
        if let Some(reason) = pivot.why_fixed() {
            entry.obstacle = Some(reason.to_owned());
        } else if found == Some(field) && entry.obstacle.as_deref() == Some(NO_DATA) {
            entry.obstacle = None;
        }
        if !pivot.sliced.contains(&field) {
            Arc::make_mut(pivot).sliced.push(field);
        }
    }
    if !names.is_empty() {
        entry.targets = Targets::Pivots(names);
    }
    // The first pivot table has the names of the items.
    found.filter(|f| {
        let (sheet, at) = places[0];
        book.sheets[sheet].pivots[at].fields.len() > *f
    })
}

fn timeline_cache(
    root: &Element,
    part: &str,
    ids: &HashMap<String, String>,
    book: &mut Workbook,
) -> CacheEntry {
    let date1904 = book.date1904;
    let state = root.child("state");
    let days = |name: &str| {
        let e = state?.child(name)?;
        let day = |name: &str| serial(&e.attr(name)?, date1904);
        Some((day("startDate")?, day("endDate")?))
    };
    let (first, end) = days("bounds").unwrap_or((0.0, 0.0));
    let mut entry = CacheEntry {
        part: part.to_owned(),
        field: text(root, "sourceName").unwrap_or_default(),
        targets: Targets::None,
        face: Face::Timeline(Timeline {
            chosen: days("selection").filter(|(a, b)| a <= b),
            first,
            end,
            scroll: first,
            date1904,
            ..Timeline::default()
        }),
        obstacle: Some(NO_DATA.into()),
    };
    let places = pivots_of(root, ids, book);
    connect(&mut entry, &places, book);
    entry
}

/// The look of one slicer, with the choices of its cache.
fn view(e: &Element, part: &str, cache: Option<&CacheEntry>, date1904: bool) -> Option<Slicer> {
    let name = text(e, "name")?;
    let mut slicer = Slicer {
        caption: text(e, "caption").unwrap_or_else(|| name.clone()),
        shows_caption: e.flag("showCaption", true) && e.flag("showHeader", true),
        style: e.attr("style"),
        part: part.to_owned(),
        ..Slicer::named(name)
    };
    let cache = cache?;
    slicer.cache_part.clone_from(&cache.part);
    slicer.field.clone_from(&cache.field);
    slicer.targets = cache.targets.clone();
    slicer.obstacle.clone_from(&cache.obstacle);
    slicer.face = cache.face.clone();
    match &mut slicer.face {
        Face::Buttons(own) => {
            own.columns = e.index("columnCount").unwrap_or(1) as u32;
            own.columns = own.columns.clamp(1, MAX_COLUMNS);
            let height = e.number("rowHeight").map(|h| (h / EMU_PER_POINT) as f32);
            own.row_height = height.unwrap_or(ROW_HEIGHT).clamp(6.0, 400.0);
        }
        Face::Timeline(own) => {
            let level = e.index("level").unwrap_or(2).min(3);
            own.level = Level::NAMES[level].0;
            let scroll = e.attr("scrollPosition").and_then(|s| serial(&s, date1904));
            own.scroll = scroll.unwrap_or(own.first);
        }
    }
    Some(slicer)
}

/// Fills in the slicers and timelines among the drawings, and tells pivot tables which of their
/// fields these filter. What cannot be read stays an empty box.
pub fn read_all(
    package: &mut Package<'_>,
    workbook: &Element,
    workbook_part: &str,
    book: &mut Workbook,
) -> Result<(), String> {
    let links = package.relationships(workbook_part)?;
    let is_cache = |kind: &str| matches!(kind, "slicerCache" | "timelineCache");
    let links: Vec<_> = links
        .into_iter()
        .filter(|l| !l.external && is_cache(&l.kind))
        .take(MAX_SLICERS)
        .collect();
    if links.is_empty() {
        return Ok(());
    }
    let ids = sheet_ids(workbook);
    let mut caches: HashMap<String, CacheEntry> = HashMap::new();
    for link in links {
        let Ok(Some(doc)) = package.document(&link.target) else {
            continue;
        };
        let Some(name) = doc.root.attr("name") else {
            continue;
        };
        let read = if link.kind == "slicerCache" {
            slicer_cache
        } else {
            timeline_cache
        };
        let entry = read(&doc.root, &link.target, &ids, book);
        caches.insert(name, entry);
    }
    let mut views: HashMap<String, Slicer> = HashMap::new();
    for index in 0..book.sheets.len() {
        let owner = book.sheets[index].part.clone();
        if owner.is_empty() {
            continue;
        }
        for link in package.relationships(&owner)? {
            if link.external || !matches!(link.kind.as_str(), "slicer" | "timeline") {
                continue;
            }
            let Ok(Some(doc)) = package.document(&link.target) else {
                continue;
            };
            for e in doc.root.elements() {
                let cache = e.attr("cache").and_then(|c| caches.get(&c));
                if views.len() < MAX_SLICERS
                    && let Some(slicer) = view(e, &link.target, cache, book.date1904)
                {
                    views.insert(slicer.name.to_lowercase(), slicer);
                }
            }
        }
    }
    for drawing in book.sheets.iter_mut().flat_map(|s| &mut s.drawings) {
        if let DrawingKind::Slicer(own) = &mut drawing.kind
            && let Some(known) = views.get(&own.name.to_lowercase())
        {
            **own = known.clone();
        }
    }
    Ok(())
}
