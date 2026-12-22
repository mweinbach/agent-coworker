//! Stores pivot tables in the parts of an .xlsx. Elements that were there keep what is not
//! understood here, so a file that Excel wrote stays close to what it was.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use super::cache::Data;
use super::compute::shared_levels;
use super::{
    Axis, BaseItem, Cache, CacheField, DataField, Filter, Function, GroupBy, GroupKind, Item, Line,
    LineKind, Order, Pivot, PivotItem, ShowAs, Source, VALUES, filter,
};
use crate::sheets::formula::now_serial;
use crate::sheets::numfmt::date_parts;
use crate::sheets::sheet_xml::escape_text;
use crate::sheets::styles::StyleSheet;
use crate::sheets::xml::{Document, Element, escape};

pub const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const NEWER: &str = "http://schemas.microsoft.com/office/spreadsheetml/2009/9/main";
/// The extensions with what Excel 2010 added.
const TABLE_EXTENSION: &str = "{962EF5D1-5CA2-4c93-8EF4-DBF5C05439D2}";
const FIELD_EXTENSION: &str = "{2946ED86-A175-432a-8AC1-64E0C546D7DE}";
const DATA_EXTENSION: &str = "{E15A36E0-9728-4e99-A89B-3F7291B0FE68}";
const VALUES_REFERENCE: &str = "4294967294";
const PREVIOUS_ITEM: u32 = 1_048_828;
const NEXT_ITEM: u32 = 1_048_829;
/// Text that is longer has to be announced.
const LONG_TEXT: usize = 255;

const TABLE_ORDER: &[&str] = &[
    "location",
    "pivotFields",
    "rowFields",
    "rowItems",
    "colFields",
    "colItems",
    "pageFields",
    "dataFields",
    "formats",
    "conditionalFormats",
    "chartFormats",
    "pivotHierarchies",
    "pivotTableStyleInfo",
    "filters",
    "rowHierarchiesUsage",
    "colHierarchiesUsage",
    "extLst",
];
const FIELD_ORDER: &[&str] = &["items", "autoSortScope", "extLst"];
const DEFINITION_ORDER: &[&str] = &[
    "cacheSource",
    "cacheFields",
    "cacheHierarchies",
    "kpis",
    "tupleCache",
    "calculatedItems",
    "calculatedMembers",
    "dimensions",
    "measureGroups",
    "maps",
    "extLst",
];
const CACHE_ORDER: &[&str] = &["sharedItems", "fieldGroup", "mpMap", "extLst"];

/// How the numbers in a definition changed.
pub struct Changes<'a> {
    pub old: &'a Pivot,
    /// For each field its number before.
    pub origin: &'a [Option<usize>],
    /// For each field the new numbers of its old items in the cache, when they changed.
    pub moved: &'a [Option<Vec<Option<u32>>>],
}

fn flag(e: &mut Element, name: &str, value: bool, default: bool) {
    if value == default {
        e.remove_attr(name);
    } else {
        e.set_attr(name, if value { "1" } else { "0" });
    }
}

fn option(e: &mut Element, name: &str, value: Option<impl std::fmt::Display>) {
    match value {
        Some(value) => e.set_attr(name, &value.to_string()),
        None => e.remove_attr(name),
    }
}

fn text(e: &mut Element, name: &str, value: Option<&str>) {
    option(e, name, value.map(escape_text));
}

/// Replaces a child, or removes it when there is nothing to say.
fn replace(root: &mut Element, name: &str, child: Option<Element>, order: &[&str]) {
    root.remove_all(name);
    if let Some(child) = child {
        root.insert_ordered(child, order);
    }
}

fn list(prefix: &str, name: &str, items: Vec<Element>) -> Option<Element> {
    if items.is_empty() {
        return None;
    }
    let mut list = Element::new(format!("{prefix}{name}")).with("count", items.len());
    for item in items {
        list.push(item);
    }
    Some(list)
}

/// Sets or removes one attribute that newer versions keep in an extension.
fn set_extension(e: &mut Element, uri: &str, element: &str, name: &str, value: Option<&str>) {
    let prefix = e.prefix().to_owned();
    let extension = e.child_mut("extLst").and_then(|l| {
        l.elements_mut()
            .find(|x| x.attr("uri").is_some_and(|u| u.eq_ignore_ascii_case(uri)))
    });
    if let Some(known) = extension.and_then(|x| x.child_mut(element)) {
        option(known, name, value);
        return;
    }
    let Some(value) = value else { return };
    let inner = Element::new(format!("x14:{element}"))
        .with(name, value)
        .with(
            "xmlns:xm",
            "http://schemas.microsoft.com/office/excel/2006/main",
        );
    let ext = Element::new(format!("{prefix}ext"))
        .with("uri", uri)
        .with("xmlns:x14", NEWER)
        .with_child(inner);
    if e.child("extLst").is_none() {
        e.push(Element::new(format!("{prefix}extLst")));
    }
    if let Some(list) = e.child_mut("extLst") {
        list.push(ext);
    }
}

fn items(prefix: &str, pivot: &Pivot, index: usize) -> Option<Element> {
    let field = &pivot.fields[index];
    if field.items.is_empty() {
        return None;
    }
    let item = |item: &PivotItem| {
        let mut e = Element::new(format!("{prefix}item"));
        text(&mut e, "n", item.caption.as_deref());
        flag(&mut e, "h", item.hidden, false);
        flag(&mut e, "sd", !item.collapsed, true);
        flag(&mut e, "m", item.gone, false);
        flag(
            &mut e,
            "f",
            pivot.cache.is_calculated(index, item.item),
            false,
        );
        e.set_attr("x", &item.item.to_string());
        e
    };
    let mut all: Vec<Element> = field.items.iter().map(item).collect();
    let total = |name: &str| Element::new(format!("{prefix}item")).with("t", name);
    if field.default_subtotal {
        all.push(total("default"));
    }
    all.extend(field.subtotals.iter().map(|f| total(f.subtotal_name())));
    list(prefix, "items", all)
}

fn write_field(e: &mut Element, pivot: &Pivot, index: usize, styles: &mut StyleSheet) {
    let field = &pivot.fields[index];
    let prefix = e.prefix().to_owned();
    let on = |axis: &[Axis]| axis.contains(&Axis::Field(index));
    let axis = if on(&pivot.rows) {
        Some("axisRow")
    } else if on(&pivot.columns) {
        Some("axisCol")
    } else if pivot.pages.iter().any(|p| p.field == index) {
        Some("axisPage")
    } else {
        None
    };
    text(e, "name", field.caption.as_deref());
    option(e, "axis", axis);
    flag(
        e,
        "dataField",
        pivot.data.iter().any(|d| d.field == index),
        false,
    );
    if e.attr("numFmtId").is_none() && axis.is_some() {
        let format = &pivot.cache.fields[index].format;
        if **format != *"General" {
            e.set_attr("numFmtId", &styles.format_id(format).to_string());
        }
    }
    if pivot.cache.fields[index].formula.is_some() {
        for place in ["dragToRow", "dragToCol", "dragToPage"] {
            e.set_attr(place, "0");
        }
    }
    flag(e, "multipleItemSelectionAllowed", field.several, false);
    flag(e, "compact", field.compact, true);
    flag(e, "outline", field.outline, true);
    flag(e, "subtotalTop", field.subtotal_on_top, true);
    flag(e, "showAll", field.show_empty, true);
    flag(e, "insertBlankRow", field.blank_line, false);
    flag(e, "includeNewItemsInFilter", field.include_new, false);
    let mut filters = pivot.filters.iter();
    let is_measured = filters.any(|f| f.field == index && f.kind.needs_value());
    flag(e, "measureFilter", is_measured, false);
    let sort = match field.order {
        Order::Manual => None,
        Order::Ascending => Some("ascending"),
        Order::Descending => Some("descending"),
    };
    option(e, "sortType", sort);
    flag(e, "defaultSubtotal", field.default_subtotal, true);
    for (function, ..) in Function::NAMES {
        let name = format!("{}Subtotal", function.subtotal_name());
        flag(e, &name, field.subtotals.contains(&function), false);
    }
    replace(e, "items", items(&prefix, pivot, index), FIELD_ORDER);
    let element = |name: &str| Element::new(format!("{prefix}{name}"));
    let scope = field
        .order_by
        .filter(|_| field.order != Order::Manual)
        .map(|data| {
            let reference = |field: String, place: usize| {
                element("reference")
                    .with("field", field)
                    .with("count", 1)
                    .with("selected", 0)
                    .with_child(element("x").with("v", place))
            };
            let mut all = vec![reference(VALUES_REFERENCE.into(), data)];
            for (other, item) in &field.order_in {
                let mut items = pivot.fields[*other].items.iter();
                let place = items.position(|i| i.item == *item);
                all.extend(place.map(|place| reference(other.to_string(), place)));
            }
            let mut area = element("pivotArea")
                .with("dataOnly", 0)
                .with("outline", 0)
                .with("fieldPosition", 0);
            if let Some(list) = list(&prefix, "references", all) {
                area.push(list);
            }
            element("autoSortScope").with_child(area)
        });
    replace(e, "autoSortScope", scope, FIELD_ORDER);
    let repeats = field.repeat_labels.then_some("1");
    set_extension(e, FIELD_EXTENSION, "pivotField", "fillDownLabels", repeats);
}

fn axis_fields(prefix: &str, name: &str, axis: &[Axis]) -> Option<Element> {
    let field = |axis: &Axis| {
        let number = match axis {
            Axis::Field(field) => *field as i64,
            Axis::Values => VALUES,
        };
        Element::new(format!("{prefix}field")).with("x", number)
    };
    list(prefix, name, axis.iter().map(field).collect())
}

fn axis_lines(prefix: &str, name: &str, lines: &[Line]) -> Option<Element> {
    let mut all = Vec::with_capacity(lines.len());
    for (at, line) in lines.iter().enumerate() {
        let mut e = Element::new(format!("{prefix}i"));
        let kind = match line.kind {
            LineKind::Item => None,
            LineKind::Grand => Some("grand"),
            LineKind::Blank => Some("blank"),
            LineKind::Subtotal(None) => Some("default"),
            LineKind::Subtotal(Some(function)) => Some(function.subtotal_name()),
        };
        option(&mut e, "t", kind);
        let shared = at
            .checked_sub(1)
            .map_or(0, |b| shared_levels(&lines[b], line));
        option(&mut e, "r", (shared > 0).then_some(shared));
        option(&mut e, "i", (line.data > 0).then_some(line.data));
        let grand = [0];
        let path = if line.kind == LineKind::Grand {
            &grand[..]
        } else {
            &line.path[shared..]
        };
        for place in path {
            let mut x = Element::new(format!("{prefix}x"));
            option(&mut x, "v", (*place > 0).then_some(*place));
            e.push(x);
        }
        all.push(e);
    }
    list(prefix, name, all)
}

fn data_field(prefix: &str, field: &DataField, styles: &mut StyleSheet) -> Element {
    let mut e = Element::new(format!("{prefix}dataField"));
    text(&mut e, "name", Some(&field.name));
    e.set_attr("fld", &field.field.to_string());
    let function = (field.function != Function::Sum).then(|| field.function.data_name());
    option(&mut e, "subtotal", function);
    let show = ShowAs::NAMES.iter().find(|n| n.0 == field.show_as);
    let (name, is_newer) = show.map_or(("normal", false), |n| (n.1, n.3));
    option(
        &mut e,
        "showDataAs",
        (!is_newer && name != "normal").then_some(name),
    );
    e.set_attr("baseField", &field.base_field.to_string());
    let item = match field.base_item {
        BaseItem::Previous => PREVIOUS_ITEM,
        BaseItem::Next => NEXT_ITEM,
        BaseItem::Item(item) => item,
    };
    e.set_attr("baseItem", &item.to_string());
    let format = field.format.as_ref().map(|f| styles.format_id(f));
    option(&mut e, "numFmtId", format);
    set_extension(
        &mut e,
        DATA_EXTENSION,
        "dataField",
        "pivotShowAs",
        is_newer.then_some(name),
    );
    e
}

/// The start of a new definition.
pub fn new_table() -> Document {
    let mut root = Element::new("pivotTableDefinition").with("xmlns", MAIN);
    for (name, value) in [
        ("applyNumberFormats", "0"),
        ("applyBorderFormats", "0"),
        ("applyFontFormats", "0"),
        ("applyPatternFormats", "0"),
        ("applyAlignmentFormats", "0"),
        ("applyWidthHeightFormats", "1"),
        ("updatedVersion", "6"),
        ("minRefreshableVersion", "3"),
        ("itemPrintTitles", "1"),
        ("createdVersion", "6"),
        ("multipleFieldFilters", "0"),
    ] {
        root.set_attr(name, value);
    }
    Document::new(root)
}

/// Brings a definition in line with the model. Returns the priorities of the conditional formats
/// that no longer belong to the pivot table.
pub fn table(
    doc: &mut Document,
    pivot: &Pivot,
    changes: Option<&Changes<'_>>,
    styles: &mut StyleSheet,
) -> Vec<String> {
    let root = &mut doc.root;
    let prefix = root.prefix().to_owned();
    text(root, "name", Some(&pivot.name));
    root.set_attr("cacheId", &pivot.cache.id.to_string());
    text(root, "dataCaption", Some(&pivot.captions.values));
    text(root, "grandTotalCaption", pivot.captions.grand.as_deref());
    text(root, "rowHeaderCaption", pivot.captions.rows.as_deref());
    text(root, "colHeaderCaption", pivot.captions.columns.as_deref());
    flag(root, "rowGrandTotals", pivot.total_row, true);
    flag(root, "colGrandTotals", pivot.total_column, true);
    flag(root, "compact", pivot.compact, true);
    flag(root, "outline", pivot.outline, false);
    flag(root, "useAutoFormatting", pivot.fits_columns, false);
    root.set_attr("indent", &pivot.indent.to_string());
    flag(root, "mergeItem", pivot.merge_labels, false);
    if changes.is_none() {
        // The settings of cells without fields follow the form as well.
        flag(root, "compactData", pivot.compact, true);
        flag(root, "outlineData", pivot.outline, false);
    }
    let on_rows = pivot.rows.iter().position(|a| *a == Axis::Values);
    flag(root, "dataOnRows", on_rows.is_some(), false);
    let place = |axis: &[Axis]| {
        let at = axis.iter().position(|a| *a == Axis::Values)?;
        (at + 1 < axis.len()).then_some(at)
    };
    option(
        root,
        "dataPosition",
        place(&pivot.rows).or_else(|| place(&pivot.columns)),
    );

    let mut dropped = Vec::new();
    if let Some(changes) = changes {
        dropped = renumber(root, pivot, changes);
    }

    let location = root.ensure_ordered("location", TABLE_ORDER);
    location.set_attr("ref", &pivot.area.to_string());
    location.set_attr("firstHeaderRow", &pivot.first_header_row.to_string());
    location.set_attr("firstDataRow", &pivot.first_data_row.to_string());
    location.set_attr("firstDataCol", &pivot.first_data_col.to_string());
    let has_pages = !pivot.pages.is_empty();
    let area = pivot.page_area().filter(|_| has_pages);
    option(location, "rowPageCount", area.map(|a| a.rows()));
    option(location, "colPageCount", area.map(|a| a.cols().div_ceil(3)));

    // Fields keep their element when they move.
    let mut old: Vec<Option<Element>> = root
        .child("pivotFields")
        .into_iter()
        .flat_map(|l| l.all("pivotField"))
        .map(|e| Some(e.clone()))
        .collect();
    let mut fields = Vec::with_capacity(pivot.fields.len());
    for index in 0..pivot.fields.len() {
        let known = changes
            .and_then(|c| c.origin.get(index).copied().flatten())
            .and_then(|o| old.get_mut(o)?.take());
        let mut e = known.unwrap_or_else(|| Element::new(format!("{prefix}pivotField")));
        write_field(&mut e, pivot, index, styles);
        fields.push(e);
    }
    replace(
        root,
        "pivotFields",
        list(&prefix, "pivotFields", fields),
        TABLE_ORDER,
    );

    let mut set = |name: &str, child: Option<Element>| replace(root, name, child, TABLE_ORDER);
    set("rowFields", axis_fields(&prefix, "rowFields", &pivot.rows));
    set(
        "rowItems",
        axis_lines(&prefix, "rowItems", &pivot.row_lines),
    );
    set(
        "colFields",
        axis_fields(&prefix, "colFields", &pivot.columns),
    );
    set(
        "colItems",
        axis_lines(&prefix, "colItems", &pivot.column_lines),
    );
    let page = |page: &super::Page| {
        let mut e = Element::new(format!("{prefix}pageField")).with("fld", page.field);
        let items = &pivot.fields[page.field].items;
        let place = page
            .item
            .and_then(|item| items.iter().position(|i| i.item == item));
        option(&mut e, "item", place);
        e.with("hier", -1)
    };
    let pages = pivot.pages.iter().map(page).collect();
    set("pageFields", list(&prefix, "pageFields", pages));
    let data = pivot
        .data
        .iter()
        .map(|d| data_field(&prefix, d, styles))
        .collect();
    set("dataFields", list(&prefix, "dataFields", data));

    write_filters(root, pivot, changes);
    if changes.is_none_or(|c| c.old.style != pivot.style) {
        let style = root.ensure_ordered("pivotTableStyleInfo", TABLE_ORDER);
        text(style, "name", pivot.style.name.as_deref());
        let on = |v: bool| if v { "1" } else { "0" };
        style.set_attr("showRowHeaders", on(pivot.style.row_headers));
        style.set_attr("showColHeaders", on(pivot.style.column_headers));
        style.set_attr("showRowStripes", on(pivot.style.row_stripes));
        style.set_attr("showColStripes", on(pivot.style.column_stripes));
        if style.attr("showLastColumn").is_none() {
            style.set_attr("showLastColumn", "1");
        }
    }
    if changes.is_none() {
        let hides = pivot.hides_values_row.then_some("1");
        set_extension(
            root,
            TABLE_EXTENSION,
            "pivotTableDefinition",
            "hideValuesRow",
            hides,
        );
    }
    dropped
}

/// The new place of each old item in the list of its field, for fields that are still shown.
fn new_places(pivot: &Pivot, changes: &Changes<'_>) -> Vec<Option<(usize, Vec<Option<u32>>)>> {
    let mut found = vec![None; changes.old.fields.len()];
    for (index, field) in pivot.fields.iter().enumerate() {
        let Some(origin) = changes.origin.get(index).copied().flatten() else {
            continue;
        };
        if !pivot.is_on_axis(index) || !changes.old.is_on_axis(origin) {
            continue;
        }
        let places: HashMap<u32, u32> = field
            .items
            .iter()
            .enumerate()
            .map(|(place, item)| (item.item, place as u32))
            .collect();
        let moved = changes.moved.get(index).and_then(Option::as_ref);
        let old = &changes.old.fields[origin].items;
        let place = |item: &PivotItem| {
            let item = match moved {
                Some(moved) => moved.get(item.item as usize).copied().flatten()?,
                None => item.item,
            };
            places.get(&item).copied()
        };
        found[origin] = Some((index, old.iter().map(place).collect()));
    }
    found
}

/// Brings formats in line with fields and items that have other numbers now, and drops
/// those of fields that are gone.
fn renumber(root: &mut Element, pivot: &Pivot, changes: &Changes<'_>) -> Vec<String> {
    let fields = new_places(pivot, changes);
    let data: Vec<Option<usize>> = changes
        .old
        .data
        .iter()
        .map(|old| {
            pivot.data.iter().position(|new| {
                new.name == old.name
                    && changes.origin.get(new.field).copied().flatten() == Some(old.field)
            })
        })
        .collect();
    let same = |old: &[Axis], new: &[Axis]| {
        old.len() == new.len()
            && old.iter().zip(new).all(|pair| match pair {
                (Axis::Values, Axis::Values) => true,
                (Axis::Field(old), Axis::Field(new)) => {
                    changes.origin.get(*new).copied().flatten() == Some(*old)
                }
                _ => false,
            })
    };
    let same_axes = same(&changes.old.rows, &pivot.rows)
        && same(&changes.old.columns, &pivot.columns)
        && changes.old.pages.len() == pivot.pages.len();
    let still_fits = |e: &mut Element| -> bool {
        let mut fits = true;
        e.walk_mut(&mut |e| {
            if e.local() != "pivotArea" {
                return;
            }
            // The button of a field also says where the field stands.
            if e.attr("axis").is_some() {
                let new = e.index("field").and_then(|f| fields.get(f)?.as_ref());
                match new {
                    Some((new, _)) if same_axes => e.set_attr("field", &new.to_string()),
                    _ => fits = false,
                }
            }
            let Some(references) = e.child_mut("references") else {
                return;
            };
            for reference in references
                .elements_mut()
                .filter(|r| r.local() == "reference")
            {
                let is_values = reference.attr("field").as_deref() == Some(VALUES_REFERENCE);
                let known = reference
                    .index("field")
                    .and_then(|f| fields.get(f)?.as_ref());
                if let Some((new, _)) = known {
                    reference.set_attr("field", &new.to_string());
                }
                fits &= is_values || known.is_some();
                for x in reference.elements_mut().filter(|x| x.local() == "x") {
                    let old = x.index("v").unwrap_or(0);
                    let new = if is_values {
                        data.get(old).copied().flatten()
                    } else {
                        known
                            .and_then(|k| k.1.get(old).copied().flatten())
                            .map(|p| p as usize)
                    };
                    match new {
                        Some(new) => x.set_attr("v", &new.to_string()),
                        None => fits = false,
                    }
                }
            }
        });
        fits
    };
    let mut dropped = Vec::new();
    for (name, own) in [
        ("formats", "format"),
        ("conditionalFormats", "conditionalFormat"),
        ("chartFormats", "chartFormat"),
    ] {
        let Some(list) = root.child_mut(name) else {
            continue;
        };
        let mut keeps = Vec::new();
        for e in list.elements_mut() {
            let fits = still_fits(e);
            if !fits && own == "conditionalFormat" {
                dropped.extend(e.attr("priority"));
            }
            keeps.push(fits);
        }
        let mut keeps = keeps.into_iter();
        list.retain_elements(|_| keeps.next().unwrap_or(true));
        let count = list.elements().count();
        list.set_attr("count", &count.to_string());
        if count == 0 {
            root.remove_all(name);
        }
    }
    dropped
}

/// Stores the filters by name, date, value, and rank. Those that were there keep their element.
fn write_filters(root: &mut Element, pivot: &Pivot, changes: Option<&Changes<'_>>) {
    let prefix = root.prefix().to_owned();
    let elements = root
        .child("filters")
        .into_iter()
        .flat_map(|l| l.all("filter"));
    let mut old: Vec<(&Filter, Element)> = changes
        .into_iter()
        .flat_map(|c| &c.old.filters)
        .zip(elements.cloned())
        .collect();
    let today = now_serial(pivot.date1904);
    let mut last = old
        .iter()
        .filter_map(|o| o.1.index("id"))
        .max()
        .unwrap_or(0);
    let mut all = Vec::with_capacity(pivot.filters.len());
    for new in &pivot.filters {
        let origin = changes.and_then(|c| c.origin.get(new.field).copied().flatten());
        let same = |o: &(&Filter, Element)| Some(o.0.field) == origin && o.0.kind == new.kind;
        all.push(match old.iter().position(same) {
            Some(at) => {
                let mut e = old.swap_remove(at).1;
                e.set_attr("fld", &new.field.to_string());
                if new.kind.needs_value() || e.attr("iMeasureFld").is_some() {
                    e.set_attr("iMeasureFld", &new.measure.to_string());
                }
                e
            }
            None => {
                last += 1;
                filter::write(&prefix, new, last, today, pivot.date1904)
            }
        });
    }
    replace(root, "filters", list(&prefix, "filters", all), TABLE_ORDER);
    // Without this, a program may keep only one filter of each field.
    let has_several = pivot.filters.iter().any(|f| {
        let mut same = pivot.filters.iter().filter(|other| other.field == f.field);
        same.nth(1).is_some() || pivot.fields[f.field].items.iter().any(|i| i.hidden)
    });
    if has_several {
        root.remove_attr("multipleFieldFilters");
    }
}

pub fn iso_date(serial: f64, date1904: bool) -> String {
    match date_parts(serial, date1904, 0) {
        // The day before January 1, 1900 has no number of its own.
        Some(d) => format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            d.year,
            d.month,
            d.day.max(1),
            d.hour,
            d.minute,
            d.second
        ),
        None => "1900-01-01T00:00:00".into(),
    }
}

/// Writes a value the way records hold it.
fn item_xml(out: &mut String, item: &Item, date1904: bool) {
    let (name, value) = match item {
        Item::Blank => ("m", None),
        Item::Number(v) => ("n", Some(crate::sheets::edit::format_number(*v))),
        Item::Date(v) => ("d", Some(iso_date(*v, date1904))),
        Item::Text(text) => {
            let text = escape(&escape_text(text));
            ("s", Some(text.replace('\n', "&#10;").replace('\t', "&#9;")))
        }
        Item::Bool(v) => ("b", Some(u8::from(*v).to_string())),
        Item::Error(e) => ("e", Some(e.as_str().to_owned())),
    };
    let _ = match value {
        Some(value) => write!(out, "<{name} v=\"{value}\"/>"),
        None => write!(out, "<{name}/>"),
    };
}

fn item_element(prefix: &str, item: &Item, date1904: bool) -> Element {
    let (name, value) = match item {
        Item::Blank => ("m", None),
        Item::Number(v) => ("n", Some(crate::sheets::edit::format_number(*v))),
        Item::Date(v) => ("d", Some(iso_date(*v, date1904))),
        Item::Text(text) => ("s", Some(escape_text(text).into_owned())),
        Item::Bool(v) => ("b", Some(u8::from(*v).to_string())),
        Item::Error(e) => ("e", Some(e.as_str().to_owned())),
    };
    let mut e = Element::new(format!("{prefix}{name}"));
    option(&mut e, "v", value);
    e
}

/// The list of a field's values, with what kinds of values there are. Excel repairs a file in which
/// these do not match.
fn shared_items(
    prefix: &str,
    field: &CacheField,
    calculated: &HashSet<u32>,
    used: &[bool],
    date1904: bool,
) -> Element {
    let mut e = Element::new(format!("{prefix}sharedItems"));
    let items = &field.items;
    let any = |test: fn(&Item) -> bool| items.iter().any(test);
    let has_blank = any(|i| matches!(i, Item::Blank));
    let has_text = any(|i| matches!(i, Item::Text(_) | Item::Bool(_) | Item::Error(_)));
    let has_number = any(|i| matches!(i, Item::Number(_)));
    let has_date = any(|i| matches!(i, Item::Date(_)));
    if !items.is_empty() {
        flag(
            &mut e,
            "containsSemiMixedTypes",
            has_blank || has_text,
            true,
        );
        flag(&mut e, "containsNonDate", has_text || has_number, true);
        flag(&mut e, "containsDate", has_date, false);
        flag(&mut e, "containsString", has_text, true);
        flag(&mut e, "containsBlank", has_blank, false);
        let kinds = [has_text, has_number, has_date]
            .iter()
            .filter(|k| **k)
            .count();
        flag(&mut e, "containsMixedTypes", kinds > 1, false);
        flag(&mut e, "containsNumber", has_number, false);
    }
    let ends = |dates: bool| {
        let values = items.iter().filter_map(move |i| match i {
            Item::Number(v) if !dates => Some(*v),
            Item::Date(v) if dates => Some(*v),
            _ => None,
        });
        values.fold(None, |ends: Option<(f64, f64)>, v| {
            Some(ends.map_or((v, v), |(low, high)| (low.min(v), high.max(v))))
        })
    };
    if let Some((low, high)) = ends(false) {
        let whole = items
            .iter()
            .all(|i| !matches!(i, Item::Number(v) if v.fract() != 0.0));
        flag(&mut e, "containsInteger", whole, false);
        e.set_attr("minValue", &crate::sheets::edit::format_number(low));
        e.set_attr("maxValue", &crate::sheets::edit::format_number(high));
    }
    if let Some((low, high)) = ends(true) {
        e.set_attr("minDate", &iso_date(low, date1904));
        e.set_attr("maxDate", &iso_date(high, date1904));
    }
    if field.lists_items {
        e.set_attr("count", &items.len().to_string());
        for (at, item) in items.iter().enumerate() {
            let mut item = item_element(prefix, item, date1904);
            let is_calculated = calculated.contains(&(at as u32));
            let is_used = used.get(at).copied().unwrap_or(true);
            flag(&mut item, "u", !is_used && !is_calculated, false);
            flag(&mut item, "f", is_calculated, false);
            e.push(item);
        }
    }
    let is_long = |i: &Item| matches!(i, Item::Text(t) if t.chars().count() > LONG_TEXT);
    flag(&mut e, "longText", items.iter().any(is_long), false);
    e
}

fn group(prefix: &str, cache: &Cache, index: usize, date1904: bool) -> Option<Element> {
    let field = &cache.fields[index];
    // The last field that groups this one.
    let parent = (0..cache.fields.len()).rfind(|&other| {
        other != index
            && cache.fields[other]
                .group
                .as_ref()
                .is_some_and(|g| g.base == index)
    });
    if parent.is_none() && field.group.is_none() {
        return None;
    }
    let mut e = Element::new(format!("{prefix}fieldGroup"));
    option(&mut e, "par", parent);
    let Some(group) = &field.group else {
        return Some(e);
    };
    e.set_attr("base", &group.base.to_string());
    match &group.kind {
        GroupKind::Steps(steps) => {
            let mut range = Element::new(format!("{prefix}rangePr"));
            flag(&mut range, "autoStart", steps.auto_start, true);
            flag(&mut range, "autoEnd", steps.auto_end, true);
            if steps.by == GroupBy::Range {
                range.set_attr("startNum", &crate::sheets::edit::format_number(steps.start));
                range.set_attr("endNum", &crate::sheets::edit::format_number(steps.end));
            } else {
                range.set_attr("groupBy", steps.by.name());
                range.set_attr("startDate", &iso_date(steps.start, date1904));
                range.set_attr("endDate", &iso_date(steps.end, date1904));
            }
            if steps.interval != 1.0 {
                let interval = crate::sheets::edit::format_number(steps.interval);
                range.set_attr("groupInterval", &interval);
            }
            e.push(range);
        }
        GroupKind::Picked(places) => {
            let x = |place: &u32| Element::new(format!("{prefix}x")).with("v", place);
            if let Some(list) = list(prefix, "discretePr", places.iter().map(x).collect()) {
                e.push(list);
            }
        }
    }
    let items = group
        .items
        .iter()
        .map(|i| item_element(prefix, i, date1904));
    if let Some(list) = list(prefix, "groupItems", items.collect()) {
        e.push(list);
    }
    Some(e)
}

/// The start of a new cache.
pub fn new_cache() -> Document {
    let root = Element::new("pivotCacheDefinition")
        .with("xmlns", MAIN)
        .with("xmlns:r", crate::sheets::package::RELATIONSHIPS)
        .with("refreshedBy", "Cowork")
        .with("createdVersion", 6)
        .with("refreshedVersion", 6)
        .with("minRefreshableVersion", 3);
    Document::new(root)
}

pub fn set_source(root: &mut Element, source: &Source) {
    let prefix = root.prefix().to_owned();
    let mut place = Element::new(format!("{prefix}worksheetSource"));
    match source {
        Source::Range { sheet, area } => {
            place.set_attr("ref", &area.to_string());
            text(&mut place, "sheet", Some(sheet));
        }
        Source::Name(name) => {
            // A name that belongs to one sheet is stored with the sheet apart.
            match crate::sheets::edit::split_range(name) {
                Ok((Some(sheet), name)) => {
                    text(&mut place, "name", Some(name));
                    text(&mut place, "sheet", Some(&sheet));
                }
                _ => text(&mut place, "name", Some(name)),
            }
        }
        // These places are as they were.
        Source::Ranges(_) | Source::File { .. } | Source::Other(_) => return,
    }
    let source = Element::new(format!("{prefix}cacheSource"))
        .with("type", "worksheet")
        .with_child(place);
    replace(root, "cacheSource", Some(source), DEFINITION_ORDER);
}

/// Brings a cache definition in line with the model.
pub fn cache(
    doc: &mut Document,
    cache: &Cache,
    data: &Data,
    origin: &[Option<usize>],
    date1904: bool,
    styles: &mut StyleSheet,
) {
    let root = &mut doc.root;
    let prefix = root.prefix().to_owned();
    root.set_attr("recordCount", &data.records.to_string());
    for name in ["saveData", "invalid"] {
        root.remove_attr(name);
    }
    let mut old: Vec<Option<Element>> = root
        .child("cacheFields")
        .into_iter()
        .flat_map(|l| l.all("cacheField"))
        .map(|e| Some(e.clone()))
        .collect();
    let mut fields = Vec::with_capacity(cache.fields.len());
    for (index, field) in cache.fields.iter().enumerate() {
        let known = origin
            .get(index)
            .copied()
            .flatten()
            .and_then(|o| old.get_mut(o)?.take());
        let mut e = known.unwrap_or_else(|| Element::new(format!("{prefix}cacheField")));
        text(&mut e, "name", Some(&field.name));
        if field.is_stored || e.attr("numFmtId").is_none() {
            e.set_attr("numFmtId", &styles.format_id(&field.format).to_string());
        }
        text(&mut e, "formula", field.formula.as_deref());
        flag(&mut e, "databaseField", field.is_stored, true);
        if field.is_stored {
            let mut used = vec![false; field.items.len()];
            for item in &data.columns[index] {
                used[*item as usize] = true;
            }
            let own = cache.calculated.iter().filter(|c| c.field == index);
            let calculated = own.map(|c| c.item).collect();
            let shared = shared_items(&prefix, field, &calculated, &used, date1904);
            replace(&mut e, "sharedItems", Some(shared), CACHE_ORDER);
        }
        replace(
            &mut e,
            "fieldGroup",
            group(&prefix, cache, index, date1904),
            CACHE_ORDER,
        );
        fields.push(e);
    }
    replace(
        root,
        "cacheFields",
        list(&prefix, "cacheFields", fields),
        DEFINITION_ORDER,
    );
    let items = super::items::write(&prefix, cache);
    replace(root, "calculatedItems", items, DEFINITION_ORDER);
}

/// The records part. None when it would be larger than a part may be.
pub fn records(cache: &Cache, data: &Data, date1904: bool, limit: usize) -> Option<String> {
    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<pivotCacheRecords xmlns=\"{MAIN}\" xmlns:r=\"{}\" count=\"{}\">",
        crate::sheets::package::RELATIONSHIPS,
        data.records
    );
    for record in 0..data.records {
        out.push_str("<r>");
        for (field, column) in cache.fields.iter().zip(&data.columns) {
            if !field.is_stored {
                continue;
            }
            let number = column[record];
            if field.lists_items {
                let _ = write!(out, "<x v=\"{number}\"/>");
            } else {
                item_xml(&mut out, &field.items[number as usize], date1904);
            }
        }
        out.push_str("</r>");
        if out.len() > limit {
            return None;
        }
    }
    out.push_str("</pivotCacheRecords>");
    Some(out)
}
