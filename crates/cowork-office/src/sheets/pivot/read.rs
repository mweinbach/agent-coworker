//! Reads the pivot parts of an .xlsx into the model.

use std::collections::HashMap;
use std::sync::Arc;

use super::{
    Axis, BaseItem, Cache, CacheField, Captions, DataField, Filter, Frame, Function, Group,
    GroupBy, GroupKind, Item, Line, LineKind, MAX_FIELDS, MAX_ITEMS, Order, Page, Pivot,
    PivotField, PivotItem, PivotStyle, ShowAs, Source, Steps, VALUES, filter, outside, ranges,
};
use crate::sheets::model::{Area, ErrorKind, Workbook};
use crate::sheets::numfmt::serial_from_date;
use crate::sheets::package::{Package, Relationship};
use crate::sheets::read_cells::unescape_text;
use crate::sheets::styles::StyleSheet;
use crate::sheets::xml::{Document, Element};

/// Pivot tables read from one workbook.
const MAX_PIVOTS: usize = 2_000;
/// The number the file uses for the values field in references.
const VALUES_REFERENCE: &str = "4294967294";
const PREVIOUS_ITEM: usize = 1_048_828;
const NEXT_ITEM: usize = 1_048_829;

/// Reads `2024-02-29T13:30:00` as the number Excel uses for that time.
pub fn serial(text: &str, date1904: bool) -> Option<f64> {
    let (date, time) = text.trim().split_once('T').unwrap_or((text.trim(), ""));
    let mut parts = date.splitn(3, '-').map(|p| p.parse::<u32>().ok());
    let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
    if !(1..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let mut seconds = 0.0;
    for (part, size) in time
        .trim_end_matches('Z')
        .split(':')
        .zip([3600.0, 60.0, 1.0])
    {
        seconds += part
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
            * size;
    }
    Some(serial_from_date(i64::from(year), month, day, date1904) + seconds / 86_400.0)
}

/// One value, in the lists of a field or in a record.
pub fn item(e: &Element, date1904: bool) -> Item {
    let text = || unescape_text(e.attr("v").unwrap_or_default());
    match e.local() {
        "n" => e.number("v").map_or(Item::Blank, Item::Number),
        "s" => Item::Text(text().into()),
        "d" => serial(&text(), date1904).map_or_else(|| Item::Text(text().into()), Item::Date),
        "b" => Item::Bool(e.flag("v", false)),
        "e" => Item::Error(ErrorKind::parse(&text()).unwrap_or(ErrorKind::Value)),
        _ => Item::Blank,
    }
}

fn items(list: Option<&Element>, date1904: bool) -> Vec<Item> {
    let known = |e: &&Element| matches!(e.local(), "n" | "s" | "d" | "b" | "e" | "m");
    list.into_iter()
        .flat_map(|l| l.elements().filter(known))
        .take(MAX_ITEMS)
        .map(|e| item(e, date1904))
        .collect()
}

const NO_CUBE: &str = "Its data is in a data model or an OLAP cube, and the file has no copy of the rows. Its fields, filters, and values can only be changed in Excel.";

/// What a cache needs to know about the rest of the file.
pub struct Around<'a> {
    /// The links of the part itself.
    pub links: &'a [Relationship],
    /// The names of the connections by their numbers.
    pub connections: &'a HashMap<usize, String>,
}

/// The cells or the name that a source gives, when both are complete.
fn cells(place: &Element) -> Source {
    let other = |reason: &str| Source::Other(reason.into());
    let sheet = place.attr("sheet");
    if let Some(name) = place.attr("name") {
        return Source::Name(match sheet {
            Some(sheet) => format!(
                "{}!{name}",
                crate::sheets::formula::rewrite::quote_sheet(&sheet)
            ),
            None => name,
        });
    }
    match (sheet, place.attr("ref").and_then(|r| Area::parse(&r))) {
        (Some(sheet), Some(area)) => Source::Range { sheet, area },
        (Some(_), None) => other("The cells with its data were deleted. Give it another source."),
        _ => other("The file does not say where its data comes from."),
    }
}

fn source(root: &Element, around: &Around) -> Source {
    let other = |reason: &str| Source::Other(reason.into());
    let Some(e) = root.child("cacheSource") else {
        return other("The file does not say where its data comes from.");
    };
    match e.attr("type").as_deref() {
        Some("worksheet") => {}
        Some("consolidation") => {
            let own = ranges::read(e, |place| match place.rel_id("id") {
                None => cells(place),
                Some(_) => other("It is in another workbook."),
            });
            return own.map_or_else(
                || other("Its data is put together from several ranges, and some of them are not in this workbook."),
                Source::Ranges,
            );
        }
        _ => {
            let id = e.index("connectionId");
            let name = id.and_then(|id| around.connections.get(&id));
            return Source::Other(match name {
                Some(name) => {
                    format!("Its data comes from a connection outside the workbook, \"{name}\".")
                }
                None => "Its data comes from a connection outside the workbook.".into(),
            });
        }
    }
    let Some(place) = e.child("worksheetSource") else {
        return other("The file does not say where its data comes from.");
    };
    if place.rel_id("id").is_some() {
        return outside::linked(place, around.links, cells(place));
    }
    cells(place)
}

fn group(e: &Element, own: usize, date1904: bool) -> Option<Group> {
    let base = e.index("base").unwrap_or(own);
    let items = items(e.child("groupItems"), date1904);
    if items.is_empty() {
        return None;
    }
    let kind = if let Some(range) = e.child("rangePr") {
        let by = range.attr("groupBy").unwrap_or_else(|| "range".into());
        let end = |number: &str, date: &str| {
            let date = range.attr(date).and_then(|d| serial(&d, date1904));
            date.or_else(|| range.number(number)).unwrap_or(0.0)
        };
        GroupKind::Steps(Steps {
            by: GroupBy::parse(&by)?,
            start: end("startNum", "startDate"),
            end: end("endNum", "endDate"),
            interval: range.number("groupInterval").unwrap_or(1.0),
            auto_start: range.flag("autoStart", true),
            auto_end: range.flag("autoEnd", true),
        })
    } else {
        let places = e.child("discretePr")?;
        let last = items.len() as u32 - 1;
        let place = |x: &Element| (x.index("v").unwrap_or(0) as u32).min(last);
        GroupKind::Picked(places.all("x").take(MAX_ITEMS).map(place).collect())
    };
    Some(Group { base, kind, items })
}

pub fn cache(
    doc: &Document,
    part: &str,
    id: u32,
    records_part: Option<String>,
    around: &Around,
    styles: &StyleSheet,
    date1904: bool,
) -> Cache {
    let root = &doc.root;
    let mut fields: Vec<CacheField> = Vec::new();
    for e in root
        .child("cacheFields")
        .into_iter()
        .flat_map(|l| l.all("cacheField"))
        .take(MAX_FIELDS)
    {
        let shared = e.child("sharedItems");
        let items = items(shared, date1904);
        let index = fields.len();
        fields.push(CacheField {
            name: unescape_text(e.attr("name").unwrap_or_default()).into(),
            lists_items: !items.is_empty(),
            items,
            format: styles.number_format(e.index("numFmtId").unwrap_or(0) as u32),
            formula: e.attr("formula"),
            group: e
                .child("fieldGroup")
                .and_then(|g| group(g, index, date1904)),
            is_stored: e.flag("databaseField", true),
        });
    }
    let has = |name: &str| {
        root.child(name)
            .is_some_and(|e| e.elements().next().is_some())
    };
    let points_nowhere = fields.iter().any(|f| {
        f.group
            .as_ref()
            .is_some_and(|g| fields.get(g.base).is_none_or(|b| !b.is_stored))
    });
    let obstacle = if has("cacheHierarchies") || has("dimensions") {
        Some(NO_CUBE)
    } else if points_nowhere {
        Some("It groups a field in a way that only Excel can calculate.")
    } else {
        None
    };
    let mut cache = Cache {
        id,
        part: part.to_owned(),
        records_part,
        source: source(root, around),
        fields,
        calculated: Vec::new(),
        obstacle: obstacle.map(str::to_owned),
    };
    match super::items::read(root, &cache) {
        Some(items) => cache.calculated = items,
        None if cache.obstacle.is_none() => {
            cache.obstacle = Some(
                "It has a calculated item for a part of the table, which only Excel can calculate."
                    .into(),
            );
        }
        None => {}
    }
    cache
}

/// The settings that newer versions keep in an extension with this element inside.
fn extension<'a>(e: &'a Element, name: &'a str) -> Option<&'a Element> {
    let list = e.child("extLst")?;
    list.all("ext").find_map(|ext| ext.child(name))
}

fn text(e: &Element, name: &str) -> Option<Arc<str>> {
    e.attr(name).map(|t| unescape_text(t).into())
}

/// The values that give the order of a field's items.
#[derive(Default)]
struct Sorting {
    by: Option<usize>,
    /// Fields of the other axis with the place of the item whose values count.
    within: Vec<(usize, usize)>,
}

/// Reads what a field is sorted by. An error when it is something that is not understood here.
fn sorting(e: &Element) -> Result<Sorting, ()> {
    let Some(scope) = e.child("autoSortScope") else {
        return Ok(Sorting::default());
    };
    let references = scope.path(&["pivotArea", "references"]).ok_or(())?;
    let mut sorting = Sorting::default();
    for reference in references.all("reference").take(MAX_FIELDS) {
        let mut chosen = reference.all("x");
        let (Some(x), None) = (chosen.next(), chosen.next()) else {
            return Err(());
        };
        let place = x.index("v").unwrap_or(0);
        if reference.attr("field").as_deref() == Some(VALUES_REFERENCE) {
            sorting.by = Some(place);
        } else {
            sorting
                .within
                .push((reference.index("field").ok_or(())?, place));
        }
    }
    // Without a value there is only one, and that is not worth naming.
    sorting.by.get_or_insert(0);
    Ok(sorting)
}

fn pivot_field(e: &Element, shown: usize) -> (PivotField, Result<Sorting, ()>) {
    let by = sorting(e);
    let order = match (e.attr("sortType").as_deref(), &by) {
        (Some("ascending"), Ok(_)) => Order::Ascending,
        (Some("descending"), Ok(_)) => Order::Descending,
        _ => Order::Manual,
    };
    let mut items = Vec::new();
    let mut known = vec![false; shown];
    for item in e.child("items").into_iter().flat_map(|l| l.all("item")) {
        if !matches!(item.attr("t").as_deref(), None | Some("data")) {
            continue;
        }
        let Some(number) = item.index("x").filter(|x| *x < shown) else {
            continue;
        };
        if std::mem::replace(&mut known[number], true) {
            continue;
        }
        items.push(PivotItem {
            item: number as u32,
            hidden: item.flag("h", false),
            collapsed: !item.flag("sd", true),
            gone: item.flag("m", false),
            caption: text(item, "n"),
        });
    }
    let has = |f: Function| e.flag(&format!("{}Subtotal", f.subtotal_name()), false);
    let field = PivotField {
        caption: text(e, "name"),
        compact: e.flag("compact", true),
        outline: e.flag("outline", true),
        subtotal_on_top: e.flag("subtotalTop", true),
        default_subtotal: e.flag("defaultSubtotal", true),
        subtotals: Function::NAMES
            .iter()
            .map(|n| n.0)
            .filter(|f| has(*f))
            .collect(),
        items,
        order,
        order_by: by.as_ref().map_or(None, |s| s.by),
        order_in: Vec::new(),
        show_empty: e.flag("showAll", true),
        blank_line: e.flag("insertBlankRow", false),
        repeat_labels: extension(e, "pivotField").is_some_and(|x| x.flag("fillDownLabels", false)),
        include_new: e.flag("includeNewItemsInFilter", false),
        several: e.flag("multipleItemSelectionAllowed", false),
    };
    (field, by)
}

fn axis(list: Option<&Element>, fields: usize) -> Option<Vec<Axis>> {
    list.into_iter()
        .flat_map(|l| l.all("field"))
        .map(|e| match e.number("x")? as i64 {
            VALUES => Some(Axis::Values),
            n => usize::try_from(n)
                .ok()
                .filter(|n| *n < fields)
                .map(Axis::Field),
        })
        .collect()
}

fn lines(list: Option<&Element>, depth: usize) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    for e in list.into_iter().flat_map(|l| l.all("i")) {
        let kind = match e.attr("t").as_deref() {
            None | Some("data") => LineKind::Item,
            Some("grand") => LineKind::Grand,
            Some("blank") => LineKind::Blank,
            Some("default") => LineKind::Subtotal(None),
            Some(name) => {
                LineKind::Subtotal(Function::NAMES.iter().find(|n| n.2 == name).map(|n| n.0))
            }
        };
        let mut path = Vec::new();
        if let Some(last) = out.last() {
            let repeated = e.index("r").unwrap_or(0).min(last.path.len());
            path.extend_from_slice(&last.path[..repeated]);
        }
        let rest = depth.saturating_sub(path.len());
        path.extend(
            e.all("x")
                .take(rest)
                .map(|x| x.index("v").unwrap_or(0) as u32),
        );
        if kind == LineKind::Grand {
            path.clear();
        }
        out.push(Line {
            kind,
            path,
            data: e.index("i").unwrap_or(0) as u32,
        });
    }
    out
}

/// Where a pivot table stands, without reading the rest of it.
pub fn frame(root: &Element) -> Option<Frame> {
    let pages = root.child("pageFields");
    Some(Frame {
        area: Area::parse(&root.child("location")?.attr("ref")?)?,
        pages: pages.map_or(0, |p| p.all("pageField").count().min(MAX_FIELDS)) as u32,
        wrap: root.index("pageWrap").unwrap_or(0) as u32,
        across: root.flag("pageOverThenDown", false),
    })
}

fn data_field(e: &Element, styles: &StyleSheet, fields: usize) -> Option<DataField> {
    let field = e.index("fld").filter(|f| *f < fields)?;
    let function = e.attr("subtotal").unwrap_or_else(|| "sum".into());
    let newer = extension(e, "dataField").and_then(|x| x.attr("pivotShowAs"));
    let show = newer
        .or_else(|| e.attr("showDataAs"))
        .unwrap_or_else(|| "normal".into());
    Some(DataField {
        field,
        name: text(e, "name").unwrap_or_default(),
        function: Function::NAMES.iter().find(|n| n.1 == function)?.0,
        show_as: ShowAs::NAMES.iter().find(|n| n.1 == show)?.0,
        // Files write -1 for no field.
        base_field: e.index("baseField").filter(|f| *f < fields).unwrap_or(0),
        base_item: match e.index("baseItem").unwrap_or(0) {
            PREVIOUS_ITEM => BaseItem::Previous,
            NEXT_ITEM => BaseItem::Next,
            n => BaseItem::Item(n as u32),
        },
        format: e
            .index("numFmtId")
            .map(|id| styles.number_format(id as u32)),
    })
}

pub fn pivot(
    doc: &Document,
    part: &str,
    cache: Arc<Cache>,
    styles: &StyleSheet,
    date1904: bool,
) -> Option<Pivot> {
    let root = &doc.root;
    let place = root.child("location")?;
    let frame = frame(root)?;
    let count = cache.fields.len();
    let mut obstacle = None;
    let mut fields: Vec<PivotField> = Vec::with_capacity(count);
    let mut sorted_within = Vec::new();
    for e in root
        .child("pivotFields")
        .into_iter()
        .flat_map(|l| l.all("pivotField"))
        .take(count)
    {
        let shown = cache.fields[fields.len()].shown_items().len();
        let (field, sorting) = pivot_field(e, shown);
        match sorting {
            Ok(own) if own.within.is_empty() => {}
            Ok(own) => sorted_within.push((fields.len(), own.within)),
            Err(()) => obstacle = Some("It is sorted in a way that only Excel can do."),
        }
        fields.push(field);
    }
    for (index, within) in sorted_within {
        let item = |(field, place): (usize, usize)| {
            let item = fields.get(field)?.items.get(place)?;
            Some((field, item.item))
        };
        let known: Option<Vec<(usize, u32)>> = within.into_iter().map(item).collect();
        // Excel goes back to the totals as well when the column is gone.
        fields[index].order_in = known.unwrap_or_default();
    }
    if fields.len() < count {
        // The cache was refreshed for another pivot table since.
        fields.resize_with(count, PivotField::default);
    }
    let rows = axis(root.child("rowFields"), count);
    let columns = axis(root.child("colFields"), count);
    let entries = root.child("dataFields");
    let all = entries.into_iter().flat_map(|l| l.all("dataField"));
    let data: Option<Vec<DataField>> = all.map(|e| data_field(e, styles, count)).collect();
    let pages = root.child("pageFields");
    let pages: Option<Vec<Page>> = pages
        .into_iter()
        .flat_map(|l| l.all("pageField"))
        .map(|e| {
            let field = e.index("fld").filter(|f| *f < count)?;
            let item = e
                .index("item")
                .and_then(|i| fields[field].items.get(i))
                .map(|i| i.item);
            Some(Page { field, item })
        })
        .collect();
    let (Some(rows), Some(columns), Some(data), Some(pages)) = (rows, columns, data, pages) else {
        return None;
    };
    let entries = root.child("filters");
    let all = entries.into_iter().flat_map(|l| l.all("filter"));
    let filters: Option<Vec<Filter>> = all.map(|e| filter::read(e, count, data.len())).collect();
    if filters.is_none() {
        obstacle = Some("It has a filter that only Excel can work out.");
    }
    if root.child("pivotHierarchies").is_some() {
        obstacle = Some(NO_CUBE);
    }
    let style = root.child("pivotTableStyleInfo");
    let depth = rows.len().max(columns.len());
    Some(Pivot {
        name: unescape_text(root.attr("name").unwrap_or_default()),
        part: part.to_owned(),
        date1904,
        area: frame.area,
        first_header_row: place.index("firstHeaderRow").unwrap_or(1) as u32,
        first_data_row: place.index("firstDataRow").unwrap_or(1) as u32,
        first_data_col: place.index("firstDataCol").unwrap_or(1) as u32,
        fields,
        sliced: Vec::new(),
        rows,
        columns,
        pages,
        page_wrap: frame.wrap,
        page_across: frame.across,
        data,
        filters: filters.unwrap_or_default(),
        total_row: root.flag("rowGrandTotals", true),
        total_column: root.flag("colGrandTotals", true),
        show_headers: root.flag("showHeaders", true),
        indent: root.index("indent").unwrap_or(1).min(127) as u32,
        merge_labels: root.flag("mergeItem", false),
        compact: root.flag("compact", true),
        outline: root.flag("outline", false),
        fits_columns: root.flag("useAutoFormatting", false),
        hides_values_row: place.index("firstDataRow") == Some(1)
            || extension(root, "pivotTableDefinition")
                .is_some_and(|x| x.flag("hideValuesRow", false)),
        captions: Captions {
            values: text(root, "dataCaption").unwrap_or_else(|| "Values".into()),
            grand: text(root, "grandTotalCaption"),
            rows: text(root, "rowHeaderCaption"),
            columns: text(root, "colHeaderCaption"),
            missing: if root.flag("showMissing", true) {
                text(root, "missingCaption")
            } else {
                Some("0".into())
            },
            error: root
                .flag("showError", false)
                .then(|| text(root, "errorCaption").unwrap_or_default()),
        },
        style: style.map_or(
            PivotStyle {
                name: None,
                ..PivotStyle::default()
            },
            |e| PivotStyle {
                name: text(e, "name"),
                row_headers: e.flag("showRowHeaders", false),
                column_headers: e.flag("showColHeaders", false),
                row_stripes: e.flag("showRowStripes", false),
                column_stripes: e.flag("showColStripes", false),
            },
        ),
        row_lines: lines(root.child("rowItems"), depth),
        column_lines: lines(root.child("colItems"), depth),
        obstacle: obstacle.map(str::to_owned),
        cache,
    })
}

/// The parts of the pivot caches with their numbers, as the workbook lists them.
pub fn cache_ids(workbook: &Element, links: &[Relationship]) -> HashMap<String, u32> {
    let entries = workbook.child("pivotCaches");
    entries
        .into_iter()
        .flat_map(|l| l.all("pivotCache"))
        .filter_map(|e| {
            let id = e.rel_id("id")?;
            let link = links.iter().find(|l| l.id == id && !l.external)?;
            Some((link.target.clone(), e.index("cacheId")? as u32))
        })
        .collect()
}

/// Reads all pivot tables into the sheets of the workbook. One that cannot be read is only noted.
pub fn read_all(
    package: &mut Package<'_>,
    workbook: &Element,
    workbook_part: &str,
    styles: &StyleSheet,
    book: &mut Workbook,
) -> Result<(), String> {
    let ids = cache_ids(workbook, &package.relationships(workbook_part)?);
    let connections = if ids.is_empty() {
        HashMap::new()
    } else {
        outside::connections(package, workbook_part)
    };
    let mut caches: HashMap<String, Arc<Cache>> = HashMap::new();
    let mut left = MAX_PIVOTS;
    for index in 0..book.sheets.len() {
        let owner = book.sheets[index].part.clone();
        if owner.is_empty() {
            continue;
        }
        for link in package.relationships(&owner)? {
            if link.external || link.kind != "pivotTable" || left == 0 {
                continue;
            }
            left -= 1;
            let read = one(
                package,
                &link.target,
                (&ids, &connections),
                &mut caches,
                styles,
                book.date1904,
            );
            let name = &book.sheets[index].name;
            match read {
                Some(pivot) => {
                    if let Some(reason) = pivot.why_fixed() {
                        book.notes.push(format!(
                            "The pivot table \"{}\" on the sheet \"{name}\" shows the values from its last update. {reason}",
                            pivot.name
                        ));
                    }
                    book.sheets[index].pivots.push(Arc::new(pivot));
                }
                None => book.notes.push(format!(
                    "Sheet \"{name}\" has a pivot table that cannot be read. Its cells show the values from its last update."
                )),
            }
        }
    }
    Ok(())
}

fn one(
    package: &mut Package<'_>,
    part: &str,
    (ids, connections): (&HashMap<String, u32>, &HashMap<usize, String>),
    caches: &mut HashMap<String, Arc<Cache>>,
    styles: &StyleSheet,
    date1904: bool,
) -> Option<Pivot> {
    let doc = package.document(part).ok()??;
    let links = package.relationships(part).ok()?;
    let target = links
        .into_iter()
        .find(|l| l.kind == "pivotCacheDefinition" && !l.external)?
        .target;
    let cache = match caches.get(&target) {
        Some(cache) => cache.clone(),
        None => {
            let own = package.document(&target).ok()??;
            let links = package.relationships(&target).ok()?;
            let records = links
                .iter()
                .find(|l| l.kind == "pivotCacheRecords" && !l.external)
                .map(|l| l.target.clone())
                .filter(|p| package.contains(p));
            let id = ids.get(&target).copied()?;
            let around = Around {
                links: &links,
                connections,
            };
            let cache = self::cache(&own, &target, id, records, &around, styles, date1904);
            let cache = Arc::new(cache);
            caches.insert(target, cache.clone());
            cache
        }
    };
    pivot(&doc, part, cache, styles, date1904)
}
