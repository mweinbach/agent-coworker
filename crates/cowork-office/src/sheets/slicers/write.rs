//! The parts that a slicer or timeline is made of, and the entries that lead to them.

use super::{Level, PivotName};
use crate::sheets::pivot::write::{MAIN, iso_date};
use crate::sheets::sheet_xml::escape_text;
use crate::sheets::xml::{Document, Element};

const X14: &str = "http://schemas.microsoft.com/office/spreadsheetml/2009/9/main";
const X15: &str = "http://schemas.microsoft.com/office/spreadsheetml/2010/11/main";
const DRAWING_MAIN: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const COMPATIBILITY: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
/// The extension of a pivot cache with the number that slicers know it by.
const CACHE_NUMBER: &str = "{725AE2AE-9491-48be-B2B4-4EB974FC3084}";
const TABLE_CACHE: &str = "{2F2917AC-EB37-4324-AD4E-5DD8C200BD13}";
const EMU_PER_POINT: f64 = 12_700.0;

/// What a box filters, which decides how the file stores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Pivot,
    Table,
    Timeline,
}

/// The name of a list in an extension, that of its entries, their namespace, and the number of the
/// extension.
struct List {
    uri: &'static str,
    list: &'static str,
    entry: &'static str,
    /// The namespace of the list, which can differ from that of its entries.
    space: &'static str,
}

impl Kind {
    pub fn cache_type(self) -> &'static str {
        match self {
            Self::Timeline => "application/vnd.ms-excel.timelineCache+xml",
            _ => "application/vnd.ms-excel.slicerCache+xml",
        }
    }

    pub fn view_type(self) -> &'static str {
        match self {
            Self::Timeline => "application/vnd.ms-excel.timeline+xml",
            _ => "application/vnd.ms-excel.slicer+xml",
        }
    }

    pub fn cache_link(self) -> &'static str {
        match self {
            Self::Timeline => {
                "http://schemas.microsoft.com/office/2011/relationships/timelineCache"
            }
            _ => "http://schemas.microsoft.com/office/2007/relationships/slicerCache",
        }
    }

    pub fn view_link(self) -> &'static str {
        match self {
            Self::Timeline => "http://schemas.microsoft.com/office/2011/relationships/timeline",
            _ => "http://schemas.microsoft.com/office/2007/relationships/slicer",
        }
    }

    pub fn cache_stem(self) -> &'static str {
        match self {
            Self::Timeline => "xl/timelineCaches/timelineCache",
            _ => "xl/slicerCaches/slicerCache",
        }
    }

    pub fn view_stem(self) -> &'static str {
        match self {
            Self::Timeline => "xl/timelines/timeline",
            _ => "xl/slicers/slicer",
        }
    }

    /// Where the workbook lists its caches.
    fn cache_list(self) -> List {
        match self {
            Self::Pivot => List {
                uri: "{BBE1A952-AA13-448e-AADC-164F8A28A991}",
                list: "x14:slicerCaches",
                entry: "x14:slicerCache",
                space: X14,
            },
            Self::Table => List {
                uri: "{46BE6895-7355-4a93-B00E-2C351335B9C9}",
                list: "x15:slicerCaches",
                entry: "x14:slicerCache",
                space: X15,
            },
            Self::Timeline => List {
                uri: "{D0CA8CA8-9F24-4464-BF8E-62219DCF47F9}",
                list: "x15:timelineCacheRefs",
                entry: "x15:timelineCacheRef",
                space: X15,
            },
        }
    }

    /// Where a sheet lists the parts with its boxes.
    fn view_list(self) -> List {
        match self {
            Self::Pivot => List {
                uri: "{A8765BA9-456A-4dab-B4F3-ACF838C121DE}",
                list: "x14:slicerList",
                entry: "x14:slicer",
                space: X14,
            },
            Self::Table => List {
                uri: "{3A4CF648-6AED-40f4-86FF-DC5316D8AED3}",
                list: "x14:slicerList",
                entry: "x14:slicer",
                space: X14,
            },
            Self::Timeline => List {
                uri: "{7E03D99C-DC04-49d9-9315-930204A7B6E9}",
                list: "x15:timelineRefs",
                entry: "x15:timelineRef",
                space: X15,
            },
        }
    }
}

fn has_uri(e: &Element, uri: &str) -> bool {
    e.attr("uri").is_some_and(|u| u.eq_ignore_ascii_case(uri))
}

/// The `extLst` of an element, added at the end when it has none.
fn extensions(root: &mut Element) -> &mut Element {
    if root.child("extLst").is_none() {
        root.push(Element::new(format!("{}extLst", root.prefix())));
    }
    root.child_mut("extLst").expect("just added")
}

/// Adds an entry with a relationship to one of the lists of a workbook or sheet. `link` is the name
/// that the attribute has there.
fn add_entry(root: &mut Element, list: &List, link: &str, id: &str) {
    let prefix = root.prefix().to_owned();
    let own = extensions(root);
    if !own.elements().any(|e| has_uri(e, list.uri)) {
        let mut holder = Element::new(list.list);
        if list.list.starts_with("x15:") && list.entry.starts_with("x14:") {
            holder.set_attr("xmlns:x14", X14);
        }
        own.push(
            Element::new(format!("{prefix}ext"))
                .with("uri", list.uri)
                .with(
                    if list.space == X14 {
                        "xmlns:x14"
                    } else {
                        "xmlns:x15"
                    },
                    list.space,
                )
                .with_child(holder),
        );
    }
    let mut known = own.elements_mut().filter(|e| has_uri(e, list.uri));
    if let Some(holder) = known.next().and_then(|e| e.elements_mut().next()) {
        // Another program may have other prefixes for the same names.
        let entry = match holder.elements().next() {
            Some(first) => first.name.clone(),
            None => list.entry.to_owned(),
        };
        holder.push(Element::new(entry).with(link, id));
    }
}

pub fn add_cache_entry(workbook: &mut Element, kind: Kind, link: &str, id: &str) {
    add_entry(workbook, &kind.cache_list(), link, id);
}

pub fn add_view_entry(sheet: &mut Element, kind: Kind, link: &str, id: &str) {
    add_entry(sheet, &kind.view_list(), link, id);
}

/// Whether a sheet lists this relationship among its boxes of one kind.
pub fn has_view_entry(sheet: &Element, kind: Kind, id: &str) -> bool {
    let own = sheet.child("extLst").into_iter();
    let mut lists = own
        .flat_map(Element::elements)
        .filter(|e| has_uri(e, kind.view_list().uri))
        .flat_map(Element::elements);
    lists.any(|l| l.elements().any(|e| e.rel_id("id").as_deref() == Some(id)))
}

/// Takes the entries with this relationship out of the lists of a workbook or sheet.
pub fn remove_entries(root: &mut Element, id: &str) {
    let lists = [Kind::Pivot, Kind::Table, Kind::Timeline]
        .into_iter()
        .flat_map(|k| [k.cache_list().uri, k.view_list().uri]);
    let uris: Vec<&str> = lists.collect();
    let Some(own) = root.child_mut("extLst") else {
        return;
    };
    let is_ours = |e: &Element| uris.iter().any(|u| has_uri(e, u));
    for ext in own.elements_mut().filter(|e| is_ours(e)) {
        for list in ext.elements_mut() {
            list.retain_elements(|e| e.rel_id("id").as_deref() != Some(id));
        }
    }
    own.retain_elements(|e| {
        !is_ours(e) || e.elements().any(|list| list.elements().next().is_some())
    });
    if own.elements().next().is_none() {
        root.remove_all("extLst");
    }
}

/// The number that slicers know the data of a pivot table by. It gets one when it has none.
pub fn cache_number(root: &mut Element, free: usize) -> usize {
    let known = super::read::extension(root, "pivotCacheDefinition");
    if let Some(number) = known.and_then(|e| e.index("pivotCacheId")) {
        return number;
    }
    let prefix = root.prefix().to_owned();
    let own = Element::new("x14:pivotCacheDefinition").with("pivotCacheId", free);
    extensions(root).push(
        Element::new(format!("{prefix}ext"))
            .with("uri", CACHE_NUMBER)
            .with("xmlns:x14", X14)
            .with_child(own),
    );
    free
}

/// Pivot tables as a cache lists them, with the numbers of their sheets.
pub fn set_pivots(root: &mut Element, pivots: &[(String, PivotName)]) {
    let prefix = root.prefix().to_owned();
    let mut list = Element::new(format!("{prefix}pivotTables"));
    for (id, pivot) in pivots {
        list.push(
            Element::new(format!("{prefix}pivotTable"))
                .with("tabId", id)
                .with("name", escape_text(&pivot.name)),
        );
    }
    root.remove_all("pivotTables");
    let order = ["pivotTables", "data", "state", "extLst"];
    root.insert_ordered(list, &order);
}

/// The choices of a new slicer. Its items are added once they are known.
pub fn new_cache(kind: Kind, name: &str, field: &str, number: usize) -> Document {
    let root = |tag: &str, space: &str| {
        Element::new(tag)
            .with("xmlns", space)
            .with("name", name)
            .with("sourceName", escape_text(field))
    };
    Document::new(match kind {
        Kind::Timeline => root("timelineCacheDefinition", X15).with_child(
            Element::new("state")
                .with("minimalRefreshVersion", 6)
                .with("lastRefreshVersion", 6)
                .with("pivotCacheId", number)
                .with("filterType", "unknown"),
        ),
        _ => root("slicerCacheDefinition", X14).with_child(
            Element::new("data").with_child(Element::new("tabular").with("pivotCacheId", number)),
        ),
    })
}

/// The choices of a slicer on a column of a table, which the filter of the table holds.
pub fn new_table_cache(name: &str, field: &str, table: usize, column: usize) -> Document {
    let own = Element::new("x15:tableSlicerCache")
        .with("tableId", table)
        .with("column", column);
    let ext = Element::new("x:ext")
        .with("uri", TABLE_CACHE)
        .with("xmlns:x15", X15)
        .with_child(own);
    Document::new(
        Element::new("slicerCacheDefinition")
            .with("xmlns", X14)
            .with("xmlns:x", MAIN)
            .with("name", name)
            .with("sourceName", escape_text(field))
            .with_child(Element::new("extLst").with_child(ext)),
    )
}

/// An item of the data with whether it is chosen and whether it has data.
pub struct Item {
    pub number: u32,
    pub chosen: bool,
    pub empty: bool,
}

pub fn set_items(root: &mut Element, items: &[Item]) {
    let Some(tabular) = root.child_mut("data").and_then(|d| d.child_mut("tabular")) else {
        return;
    };
    let prefix = tabular.prefix().to_owned();
    let mut list = Element::new(format!("{prefix}items")).with("count", items.len());
    for item in items {
        let mut e = Element::new(format!("{prefix}i")).with("x", item.number);
        if item.chosen {
            e.set_attr("s", "1");
        }
        if item.empty {
            e.set_attr("nd", "1");
        }
        list.push(e);
    }
    tabular.remove_all("items");
    tabular.insert_ordered(list, &["items", "extLst"]);
}

/// The chosen days of a timeline with the filter that they make, and the days it covers.
pub struct State<'a> {
    pub chosen: Option<(f64, f64)>,
    /// The number of the filter and the pivot table that has it, with the number of its sheet.
    pub filter: Option<(usize, &'a str, &'a str)>,
    pub bounds: Option<(f64, f64)>,
    pub date1904: bool,
}

pub fn set_state(root: &mut Element, new: &State<'_>) {
    let Some(state) = root.child_mut("state") else {
        return;
    };
    let prefix = state.prefix().to_owned();
    let days = |name: &str, (first, last): (f64, f64)| {
        Element::new(format!("{prefix}{name}"))
            .with("startDate", iso_date(first, new.date1904))
            .with("endDate", iso_date(last, new.date1904))
    };
    let order = ["selection", "bounds", "extLst"];
    state.remove_all("selection");
    for name in [
        "filterId",
        "filterPivotName",
        "filterTabId",
        "singleRangeFilterState",
    ] {
        state.remove_attr(name);
    }
    let kind = if new.chosen.is_some() {
        "dateBetween"
    } else {
        "unknown"
    };
    state.set_attr("filterType", kind);
    if let Some(chosen) = new.chosen {
        state.insert_ordered(days("selection", chosen), &order);
        state.set_attr("singleRangeFilterState", "1");
        if let Some((id, name, sheet)) = new.filter {
            state.set_attr("filterId", &id.to_string());
            state.set_attr("filterPivotName", &escape_text(name));
            state.set_attr("filterTabId", sheet);
        }
    }
    if let Some(bounds) = new.bounds {
        state.remove_all("bounds");
        state.insert_ordered(days("bounds", bounds), &order);
    }
}

/// The list for the boxes of a sheet, still without one.
pub fn new_views(kind: Kind) -> Document {
    Document::new(match kind {
        Kind::Timeline => Element::new("timelines").with("xmlns", X15),
        _ => Element::new("slicers").with("xmlns", X14),
    })
}

pub fn new_view(kind: Kind, prefix: &str, name: &str, cache: &str, caption: &str) -> Element {
    let own = |tag: &str| {
        Element::new(format!("{prefix}{tag}"))
            .with("name", escape_text(name))
            .with("cache", cache)
            .with("caption", escape_text(caption))
    };
    match kind {
        Kind::Timeline => own("timeline")
            .with("level", Level::Months.number())
            .with("selectionLevel", Level::Months.number()),
        _ => own("slicer").with("rowHeight", row_height(f64::from(super::ROW_HEIGHT))),
    }
}

pub fn row_height(points: f64) -> i64 {
    (points * EMU_PER_POINT).round() as i64
}

/// What stands in the drawing for a box, with a plain one for programs that do not know it.
pub fn drawing(kind: Kind, name: &str) -> Element {
    let (alias, space, requires, needed) = match kind {
        Kind::Pivot => (
            "sle:slicer",
            "http://schemas.microsoft.com/office/drawing/2010/slicer",
            "a14",
            "http://schemas.microsoft.com/office/drawing/2010/main",
        ),
        Kind::Table => (
            "sle:slicer",
            "http://schemas.microsoft.com/office/drawing/2010/slicer",
            "sle15",
            "http://schemas.microsoft.com/office/drawing/2012/slicer",
        ),
        Kind::Timeline => (
            "tsle:timeslicer",
            "http://schemas.microsoft.com/office/drawing/2012/timeslicer",
            "tsle",
            "http://schemas.microsoft.com/office/drawing/2012/timeslicer",
        ),
    };
    let e = Element::new;
    let prefix = alias.split(':').next().unwrap_or_default();
    let size = |x: &'static str, y: &'static str, tag: &'static str| e(tag).with(x, 0).with(y, 0);
    let own = e(alias)
        .with(&format!("xmlns:{prefix}"), space)
        .with("name", escape_text(name));
    let properties = |tag: &'static str, inner: &'static str| {
        e(tag)
            .with_child(e("xdr:cNvPr").with("id", 1).with("name", escape_text(name)))
            .with_child(e(inner))
    };
    let frame = e("xdr:graphicFrame")
        .with("macro", "")
        .with_child(properties("xdr:nvGraphicFramePr", "xdr:cNvGraphicFramePr"))
        .with_child(
            e("xdr:xfrm")
                .with_child(size("x", "y", "a:off"))
                .with_child(size("cx", "cy", "a:ext")),
        )
        .with_child(
            e("a:graphic").with_child(e("a:graphicData").with("uri", space).with_child(own)),
        );
    let what = if kind == Kind::Timeline {
        "This shape is a timeline. Timelines work in Excel 2013 and later."
    } else {
        "This shape is a slicer. Slicers work in Excel 2010 and later."
    };
    let run = e("a:r")
        .with_child(e("a:rPr").with("lang", "en-US").with("sz", 1100))
        .with_child(e("a:t").with_text(what));
    let line = e("a:ln")
        .with("w", 1)
        .with_child(e("a:solidFill").with_child(e("a:prstClr").with("val", "gray")));
    let shape = e("xdr:sp")
        .with("macro", "")
        .with("textlink", "")
        .with_child(properties("xdr:nvSpPr", "xdr:cNvSpPr"))
        .with_child(
            e("xdr:spPr")
                .with_child(
                    e("a:xfrm")
                        .with_child(size("x", "y", "a:off"))
                        .with_child(size("cx", "cy", "a:ext")),
                )
                .with_child(
                    e("a:prstGeom")
                        .with("prst", "rect")
                        .with_child(e("a:avLst")),
                )
                .with_child(e("a:solidFill").with_child(e("a:prstClr").with("val", "white")))
                .with_child(line),
        )
        .with_child(
            e("xdr:txBody")
                .with_child(e("a:bodyPr").with("vertOverflow", "clip"))
                .with_child(e("a:lstStyle"))
                .with_child(e("a:p").with_child(run)),
        );
    e("mc:AlternateContent")
        .with("xmlns:mc", COMPATIBILITY)
        .with("xmlns:a", DRAWING_MAIN)
        .with_child(
            e("mc:Choice")
                .with(&format!("xmlns:{requires}"), needed)
                .with("Requires", requires)
                .with_child(frame),
        )
        .with_child(e("mc:Fallback").with_child(shape))
}
