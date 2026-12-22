//! The rows a pivot table summarizes, as numbers of items: read from the file's own copy or from the
//! cells they came from.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use quick_xml::events::Event;

use super::{
    Cache, CacheField, Group, GroupKind, Item, MAX_CACHED_VALUES, MAX_FIELDS, MAX_ITEMS,
    MAX_RECORDS, Source, group,
};
use crate::sheets::edit::split_range;
use crate::sheets::model::{Area, Value, Workbook};
use crate::sheets::numfmt::NumberFormat;
use crate::sheets::xml::Element;

/// Values that count as the same item. Text is compared without upper and lower case.
#[derive(PartialEq, Eq, Hash)]
enum Key {
    Blank,
    Number(u64),
    Date(u64),
    Text(String),
    Bool(bool),
    Error(&'static str),
}

impl Key {
    fn of(item: &Item) -> Self {
        // Zero with a minus sign is still zero.
        let bits = |v: f64| (v + 0.0).to_bits();
        match item {
            Item::Blank => Self::Blank,
            Item::Number(v) => Self::Number(bits(*v)),
            Item::Date(v) => Self::Date(bits(*v)),
            Item::Text(text) => Self::Text(text.to_lowercase()),
            Item::Bool(v) => Self::Bool(*v),
            Item::Error(e) => Self::Error(e.as_str()),
        }
    }
}

/// Items with a number for each.
#[derive(Default)]
pub struct Interner {
    pub items: Vec<Item>,
    known: HashMap<Key, u32>,
}

impl Interner {
    pub fn new(items: &[Item]) -> Self {
        let mut own = Self {
            items: items.to_vec(),
            known: HashMap::with_capacity(items.len()),
        };
        for (at, item) in items.iter().enumerate() {
            own.known.entry(Key::of(item)).or_insert(at as u32);
        }
        own
    }

    pub fn find(&self, item: &Item) -> Option<u32> {
        self.known.get(&Key::of(item)).copied()
    }

    pub fn number(&mut self, item: Item) -> u32 {
        let next = self.items.len() as u32;
        let number = *self.known.entry(Key::of(&item)).or_insert(next);
        if number == next {
            self.items.push(item);
        }
        number
    }
}

/// For every stored field the item of each record. Fields without values have an empty list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Data {
    pub columns: Vec<Vec<u32>>,
    pub records: usize,
}

const TOO_LARGE: &str = "The data of the pivot table is too large to work out here.";

/// The cache with every value in its lists, and the records of the file's own copy.
pub fn from_records(cache: &Cache, xml: &str, date1904: bool) -> Result<(Cache, Data), String> {
    let stored: Vec<usize> = (0..cache.fields.len())
        .filter(|&f| cache.fields[f].is_stored)
        .collect();
    let mut lists: Vec<Interner> = cache
        .fields
        .iter()
        .map(|f| Interner::new(&f.items))
        .collect();
    let listed: Vec<u32> = lists.iter().map(|l| l.items.len() as u32).collect();
    let mut columns = vec![Vec::new(); cache.fields.len()];
    let mut records = 0;
    // The place in the record being read.
    let mut place: Option<usize> = None;
    let mut reader = quick_xml::Reader::from_str(xml);
    loop {
        let event = reader
            .read_event()
            .map_err(|e| format!("The data of the pivot table cannot be read. {e}"))?;
        let is_empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(tag) | Event::Empty(tag) => {
                let tag = Element::from_tag(&tag)?;
                match (tag.local(), place) {
                    ("r", None) => {
                        records += 1;
                        if records > MAX_RECORDS || records * stored.len() > MAX_CACHED_VALUES {
                            return Err(TOO_LARGE.into());
                        }
                        place = Some(0);
                        if is_empty {
                            finish(&mut columns, &stored, &mut lists, records);
                            place = None;
                        }
                    }
                    (kind @ ("x" | "n" | "s" | "d" | "b" | "e" | "m"), Some(at)) => {
                        let Some(&field) = stored.get(at) else {
                            continue;
                        };
                        let number = if kind == "x" {
                            let number = tag.index("v").unwrap_or(usize::MAX);
                            if number >= listed[field] as usize {
                                return Err("The data of the pivot table is damaged.".into());
                            }
                            number as u32
                        } else {
                            lists[field].number(super::read::item(&tag, date1904))
                        };
                        columns[field].push(number);
                        place = Some(at + 1);
                    }
                    _ => {}
                }
            }
            Event::End(tag) if crate::sheets::xml::local(tag.name().as_ref()) == "r" => {
                finish(&mut columns, &stored, &mut lists, records);
                place = None;
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let mut full = cache.clone();
    for (field, list) in full.fields.iter_mut().zip(lists) {
        field.items = list.items;
    }
    Ok((full, Data { columns, records }))
}

/// Fills a record that ended early with blanks, so that all columns have the same length.
fn finish(columns: &mut [Vec<u32>], stored: &[usize], lists: &mut [Interner], records: usize) {
    for &field in stored {
        if columns[field].len() < records {
            let blank = lists[field].number(Item::Blank);
            columns[field].push(blank);
        }
    }
}

/// The cells with the headings and rows of a source.
pub fn source_area(book: &Workbook, source: &Source) -> Result<(usize, Area), String> {
    let (sheet, area) = match source {
        Source::Ranges(_) | Source::File { .. } | Source::Other(_) => {
            let reason = source.why_unread();
            return Err(reason.unwrap_or_else(|| "Its data is in several ranges.".into()));
        }
        Source::Range { sheet, area } => {
            let index = book.sheet_index(sheet).ok_or_else(|| {
                format!("The data of the pivot table was on the sheet \"{sheet}\", which is gone. Choose other cells for it.")
            })?;
            (index, *area)
        }
        Source::Name(name) => named_area(book, name).ok_or_else(|| {
            format!("The data of the pivot table was in \"{name}\", which is gone. Choose other cells for it.")
        })?,
    };
    // Whole columns end where the data does.
    let used = book.sheets[sheet].used_area();
    let bottom = used.map_or(area.top, |u| u.bottom.clamp(area.top, area.bottom));
    let right = used.map_or(area.left, |u| u.right.max(area.left));
    let area = Area {
        bottom: if area.is_all_rows() || area.rows() as usize > MAX_RECORDS {
            bottom
        } else {
            area.bottom
        },
        right: if area.is_all_cols() {
            right.min(area.right)
        } else {
            area.right
        },
        ..area
    };
    Ok((sheet, area))
}

fn named_area(book: &Workbook, name: &str) -> Option<(usize, Area)> {
    let lower = name.to_lowercase();
    for (index, sheet) in book.sheets.iter().enumerate() {
        for table in &sheet.tables {
            if table.name.to_lowercase() == lower {
                let area = table.data_area().map_or(table.area, |data| Area {
                    top: table.area.top,
                    ..data
                });
                return Some((index, area));
            }
        }
    }
    let (own, name) = match split_range(name) {
        Ok((Some(sheet), rest)) => (book.sheet_index(&sheet), rest.to_lowercase()),
        _ => (None, lower),
    };
    let found = book
        .names
        .iter()
        .find(|n| n.name.to_lowercase() == name && (n.sheet == own || n.sheet.is_none()))?;
    let (sheet, address) = split_range(&found.formula).ok()?;
    let index = book.sheet_index(&sheet?)?;
    Some((index, Area::parse(address)?))
}

/// The headings of the fields, each with its own name.
fn headings(book: &Workbook, sheet: usize, area: Area) -> Result<Vec<Arc<str>>, String> {
    let mut used = HashSet::new();
    let mut names = Vec::with_capacity(area.cols() as usize);
    for col in area.left..=area.right {
        let cell = book.sheets[sheet].cell(area.top, col);
        let name = cell.map(|c| book.shown(c).text).unwrap_or_default();
        if name.trim().is_empty() {
            return Err(format!(
                "The column {} of the data has no heading. Give every column a heading in the first row.",
                crate::sheets::model::col_name(col)
            ));
        }
        let mut free = name.clone();
        let mut count = 1;
        while !used.insert(free.to_lowercase()) {
            count += 1;
            free = format!("{name}{count}");
        }
        names.push(free.into());
    }
    Ok(names)
}

fn item_of(value: &Value, is_date: bool) -> Item {
    match value {
        Value::Empty => Item::Blank,
        Value::Number(v) if is_date => Item::Date(*v),
        Value::Number(v) => Item::Number(*v),
        Value::Text(text) => Item::Text(text.clone()),
        Value::Bool(v) => Item::Bool(*v),
        Value::Error(e) => Item::Error(*e),
    }
}

/// A cache filled again from its source.
pub struct Fresh {
    pub cache: Cache,
    pub data: Data,
    /// For each field its number before.
    pub origin: Vec<Option<usize>>,
}

/// For each field the new numbers of its items, or nothing when they stayed the same.
pub type Moves = Vec<Option<Vec<Option<u32>>>>;

/// Reads the source again. `keeps` says for a field whether a pivot table still names its items, so
/// that they keep their numbers.
pub fn from_source(
    old: &Cache,
    book: &Workbook,
    keeps: &dyn Fn(usize) -> bool,
) -> Result<Fresh, String> {
    if let Source::Ranges(parts) = &old.source {
        let (gathered, source) = super::ranges::gather(book, parts, old)?;
        let inner = Cache {
            source,
            ..old.clone()
        };
        let mut fresh = from_source(&inner, &gathered, keeps)?;
        fresh.cache.source = old.source.clone();
        return Ok(fresh);
    }
    let (sheet, area) = source_area(book, &old.source)?;
    if area.rows() < 2 {
        return Err(
            "The data of the pivot table needs a row of headings and at least one row below it."
                .into(),
        );
    }
    let records = area.rows() as usize - 1;
    let count = area.cols() as usize;
    if count > MAX_FIELDS || records > MAX_RECORDS || records * count > MAX_CACHED_VALUES {
        return Err(TOO_LARGE.into());
    }
    let names = headings(book, sheet, area)?;
    let mut origin: Vec<Option<usize>> = Vec::new();
    let mut fields = Vec::new();
    let mut lists = Vec::new();
    for name in names {
        let known = old
            .field(&name)
            .filter(|f| old.fields[*f].is_stored && !origin.contains(&Some(*f)));
        let field = known.map(|f| &old.fields[f]);
        // Calculated items are only in the list, so it has to stay.
        let has_formulas = old.calculated.iter().any(|c| Some(c.field) == known);
        let keeps = has_formulas || known.is_some_and(keeps);
        lists.push(Interner::new(match field {
            Some(field) if keeps => &field.items,
            _ => &[],
        }));
        fields.push(CacheField {
            name,
            items: Vec::new(),
            format: field.map_or_else(|| "General".into(), |f| f.format.clone()),
            formula: None,
            group: field.and_then(|f| f.group.clone()),
            is_stored: true,
            lists_items: field.is_some_and(|f| f.lists_items) || keeps,
        });
        origin.push(known);
    }
    let mut columns = vec![Vec::with_capacity(records); count];
    let mut dates: HashMap<u32, bool> = HashMap::new();
    let empty = Value::Empty;
    for row in area.top + 1..=area.bottom {
        let cells = book.sheets[sheet].rows.get(row);
        for (at, col) in (area.left..=area.right).enumerate() {
            let cell = cells.and_then(|r| r.cell(col));
            let is_date = cell.is_some_and(|c| {
                matches!(c.value, Value::Number(_))
                    && *dates.entry(c.style).or_insert_with(|| {
                        NumberFormat::cached(&book.style(c.style).number_format).is_date()
                    })
            });
            if is_date
                && *fields[at].format == *"General"
                && let Some(cell) = cell
            {
                fields[at].format = book.style(cell.style).number_format.clone();
            }
            let item = item_of(cell.map_or(&empty, |c| &c.value), is_date);
            columns[at].push(lists[at].number(item));
        }
        if lists.iter().any(|l| l.items.len() > MAX_ITEMS) {
            return Err(TOO_LARGE.into());
        }
    }
    for (field, list) in fields.iter_mut().zip(lists) {
        // Only plain numbers and dates may stand in the records themselves.
        field.lists_items |= list
            .items
            .iter()
            .any(|i| matches!(i, Item::Text(_) | Item::Bool(_) | Item::Error(_)));
        field.items = list.items;
    }
    let mut cache = Cache {
        fields,
        ..old.clone()
    };
    cache.calculated.retain_mut(|own| {
        let place = origin.iter().position(|o| *o == Some(own.field));
        own.field = place.unwrap_or(0);
        // The data can have an item of the same name by now, and then that one counts.
        place.is_some_and(|p| !columns[p].contains(&own.item))
    });
    add_derived(old, &mut cache, &mut columns, &mut origin);
    for index in 0..cache.fields.len() {
        if let Some(mut group) = cache.fields[index].group.take() {
            let base = group.base;
            refill(&mut group, &cache.fields[base].items, book.date1904);
            cache.fields[index].group = Some(group);
        }
    }
    Ok(Fresh {
        cache,
        data: Data { columns, records },
        origin,
    })
}

/// Adds the groups and calculations of the old cache, which the source does not have.
fn add_derived(
    old: &Cache,
    cache: &mut Cache,
    columns: &mut Vec<Vec<u32>>,
    origin: &mut Vec<Option<usize>>,
) {
    for (index, field) in old.fields.iter().enumerate() {
        if field.is_stored {
            continue;
        }
        if let Some(group) = &field.group
            && !origin.contains(&Some(group.base))
        {
            continue;
        }
        cache.fields.push(field.clone());
        columns.push(Vec::new());
        origin.push(Some(index));
    }
    for field in &mut cache.fields {
        if let Some(group) = &mut field.group {
            let place = origin.iter().position(|o| *o == Some(group.base));
            group.base = place.unwrap_or(0);
        }
    }
}

/// For each field the new number of each item it showed before, when the numbers changed.
pub fn moves(old: &Cache, new: &Cache, origin: &[Option<usize>]) -> Moves {
    let place = |(index, field): (usize, &CacheField)| {
        let before = old.fields[origin.get(index).copied().flatten()?].shown_items();
        let after = field.shown_items();
        if after.starts_with(before) {
            return None;
        }
        let known = Interner::new(after);
        let last = after.len().saturating_sub(1) as u32;
        let is_stepped = matches!(
            field.group.as_ref().map(|g| &g.kind),
            Some(GroupKind::Steps(_))
        );
        let to = |(at, item): (usize, &Item)| match at {
            // The ends of a group keep their place, whatever they are called.
            0 if is_stepped => Some(0),
            n if is_stepped && n + 1 == before.len() => Some(last),
            _ => known.find(item),
        };
        Some(before.iter().enumerate().map(to).collect())
    };
    new.fields.iter().enumerate().map(place).collect()
}

/// Brings a group in line with the values of its field.
pub fn refill(own: &mut Group, items: &[Item], date1904: bool) {
    match &mut own.kind {
        GroupKind::Steps(steps) => {
            group::fit(steps, items);
            own.items = group::names(steps, items, date1904);
        }
        GroupKind::Picked(places) => {
            // Values that came later are not in a group with others yet.
            let mut list = Interner::new(&own.items);
            for item in items.iter().skip(places.len()) {
                places.push(list.number(item.clone()));
            }
            own.items = list.items;
        }
    }
}

/// For each item of the field with the values, the item that the pivot table shows for it.
pub fn shown_numbers(cache: &Cache, field: usize, date1904: bool) -> (usize, Option<Vec<u32>>) {
    let Some(group) = &cache.fields[field].group else {
        return (field, None);
    };
    let base = &cache.fields[group.base].items;
    let last = group.items.len().saturating_sub(1) as u32;
    let numbers = match &group.kind {
        GroupKind::Steps(steps) => base
            .iter()
            .map(|item| group::place(steps, item, group.items.len(), date1904))
            .collect(),
        GroupKind::Picked(places) => (0..base.len())
            .map(|at| places.get(at).copied().unwrap_or(last).min(last))
            .collect(),
    };
    (group.base, Some(numbers))
}
