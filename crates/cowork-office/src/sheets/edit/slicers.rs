//! Slicers and timelines: adding, choosing, connecting, and keeping them in step with what they
//! filter.

use std::sync::Arc;

use super::Editor;
use super::drawings::{self, Place, new_anchor};
use super::ops::Action;
use crate::sheets::drawings::slicer_name;
use crate::sheets::formula::token::same_name;
use crate::sheets::layout::{Metrics, drawing_rect};
use crate::sheets::model::{Area, DrawingKind, Workbook};
use crate::sheets::numfmt::{date_parts, serial_from_date};
use crate::sheets::pivot::api::find as find_pivot;
use crate::sheets::pivot::cache::Data;
use crate::sheets::pivot::change::{FieldWish, Label, Wish, choose_like, let_go};
use crate::sheets::pivot::compute::items_with_data;
use crate::sheets::pivot::filter::{FilterWish, FilterWishes, date, date_text};
use crate::sheets::pivot::{Compare, Filter, FilterKind, GroupKind, Item, Pivot, compare_items};
use crate::sheets::sheet_xml::escape_text;
use crate::sheets::slicers::read::{extension, sheet_ids};
use crate::sheets::slicers::write::{self, Kind, State};
use crate::sheets::slicers::{Face, Level, MAX_COLUMNS, PivotName, Slicer, Targets};
use crate::sheets::xml::Element;

/// The sizes that Excel gives new ones, in points.
const SLICER_SIZE: (f64, f64) = (144.0, 189.0);
const TIMELINE_SIZE: (f64, f64) = (263.0, 108.0);
/// Space between a new one and what it stands next to.
const MARGIN: f64 = 10.0;
/// Pivot tables that one slicer may filter.
const MAX_PIVOTS: usize = 500;

/// A cache of a slicer or timeline with the pivot tables that it filters.
pub struct SlicerLink {
    part: String,
    is_timeline: bool,
    field: String,
    /// Each with the place of its sheet.
    pivots: Vec<(usize, String)>,
}

impl SlicerLink {
    fn has(&self, sheet: usize, pivot: &Pivot) -> bool {
        let mut pivots = self.pivots.iter();
        pivots.any(|(s, name)| *s == sheet && same_name(name, &pivot.name))
    }
}

fn dates_of(pivot: &Pivot, field: usize) -> Option<&FilterKind> {
    let mut filters = pivot.filters.iter();
    let own = filters.find(|f| f.field == field && f.kind.is_by_date());
    own.map(|f| &f.kind)
}

/// Gives `other` the choices of `own` in the fields whose slicer both share. Returns whether that
/// changes it.
pub fn follow(
    links: &[SlicerLink],
    (own_sheet, own): (usize, &Pivot),
    (sheet, other): (usize, &mut Pivot),
) -> Result<bool, String> {
    let mut changes = false;
    for link in links {
        if !link.has(own_sheet, own) || !link.has(sheet, other) {
            continue;
        }
        let fields = (own.cache.field(&link.field), other.cache.field(&link.field));
        let (Some(from), Some(field)) = fields else {
            continue;
        };
        let changed = if link.is_timeline {
            let wanted = dates_of(own, from).cloned();
            let differs = dates_of(other, field) != wanted.as_ref();
            if differs {
                other
                    .filters
                    .retain(|f| f.field != field || f.kind.needs_value());
                other.filters.extend(wanted.map(|kind| Filter {
                    field,
                    kind,
                    measure: 0,
                }));
            }
            differs
        } else {
            from == field && choose_like(other, field, own)?
        };
        if changed && let Some(reason) = other.why_fixed() {
            return Err(format!(
                "A slicer also filters the pivot table \"{}\", which cannot be changed here. {reason}",
                other.name
            ));
        }
        changes |= changed;
    }
    Ok(changes)
}

/// The first day of the first year with data, and the day after the last one.
fn years_of(pivot: &Pivot, field: usize) -> Option<(f64, f64)> {
    let fields = &pivot.cache.fields;
    let base = fields[field].group.as_ref().map_or(field, |g| g.base);
    let days = fields.get(base)?.items.iter().filter_map(|i| match i {
        Item::Date(day) => Some(*day),
        _ => None,
    });
    let (first, last) = days.fold((f64::MAX, f64::MIN), |(a, b), d| (a.min(d), b.max(d)));
    let year = |day: f64| Some(date_parts(day.max(1.0), pivot.date1904, 0)?.year);
    let new_year = |year: i64| serial_from_date(year, 1, 1, pivot.date1904);
    Some((new_year(year(first)?), new_year(year(last)? + 1)))
}

/// The first of these names that is free: the name alone, or with a number.
fn free(name: &str, between: &str, is_taken: impl Fn(&str) -> bool) -> String {
    let numbered = (1..).map(|n| format!("{name}{between}{n}"));
    let mut all = std::iter::once(name.to_owned()).chain(numbered);
    all.find(|n| !is_taken(n)).unwrap_or_default()
}

fn unescape(text: String) -> String {
    crate::sheets::read_cells::unescape_text(text)
}

fn list(names: &[String]) -> String {
    let shown: Vec<String> = names.iter().take(40).map(|n| format!("\"{n}\"")).collect();
    shown.join(", ")
}

impl Editor<'_> {
    /// The parts of the workbook that slicers and timelines keep their choices in.
    fn slicer_caches(&mut self) -> Result<Vec<(String, String)>, String> {
        let owner = self.file.workbook_part.clone();
        let links = self.file.package.relationships(&owner)?;
        Ok(links
            .into_iter()
            .filter(|l| !l.external && matches!(l.kind.as_str(), "slicerCache" | "timelineCache"))
            .filter(|l| self.file.package.contains(&l.target))
            .map(|l| (l.target, l.kind))
            .collect())
    }

    /// The number that slicers use for a sheet.
    fn sheet_id(&self, sheet: usize) -> String {
        let name = self.sheet_name(sheet);
        let ids = sheet_ids(&self.file.workbook.root);
        let own = ids.into_iter().find(|(_, n)| n == name);
        own.map(|(id, _)| id).unwrap_or_default()
    }

    /// Which pivot tables each slicer and timeline filters.
    pub fn slicer_links(&mut self) -> Result<Vec<SlicerLink>, String> {
        let caches = self.slicer_caches()?;
        if caches.is_empty() {
            return Ok(Vec::new());
        }
        let ids = sheet_ids(&self.file.workbook.root);
        let mut links = Vec::new();
        for (part, kind) in caches {
            let root = self.document(&part)?.root;
            let entries = root.child("pivotTables").into_iter();
            let pivots = entries.flat_map(Element::elements).filter_map(|e| {
                let sheet = ids.get(&e.attr("tabId")?)?;
                let sheet = self.file.sheets.iter().position(|s| s.name == *sheet)?;
                Some((sheet, unescape(e.attr("name")?)))
            });
            let pivots: Vec<(usize, String)> = pivots.collect();
            if !pivots.is_empty() {
                links.push(SlicerLink {
                    part,
                    is_timeline: kind == "timelineCache",
                    field: unescape(root.attr("sourceName").unwrap_or_default()),
                    pivots,
                });
            }
        }
        Ok(links)
    }

    /// Writes what is chosen in the pivot tables into the slicers and timelines that filter them.
    pub fn sync_slicers(
        &mut self,
        links: &[SlicerLink],
        pivots: &[(usize, Pivot)],
        data: &Data,
    ) -> Result<(), String> {
        for link in links {
            let own = pivots.iter().filter(|(sheet, p)| {
                p.obstacle.is_none() && link.has(*sheet, p) && p.cache.field(&link.field).is_some()
            });
            let own: Vec<&(usize, Pivot)> = own.collect();
            let Some((sheet, first)) = own.first() else {
                continue;
            };
            let Some(field) = first.cache.field(&link.field) else {
                continue;
            };
            let mut doc = self.document(&link.part)?;
            if link.is_timeline {
                let chosen = match dates_of(first, field) {
                    Some(FilterKind::Date {
                        compare: Compare::Between,
                        first,
                        second,
                        ..
                    }) => Some((first.floor(), second.floor())),
                    _ => None,
                };
                let id = self.sheet_id(*sheet);
                let table = self.document(&first.part)?.root;
                let filters = table.child("filters").into_iter();
                let filter = filters
                    .flat_map(Element::elements)
                    .find(|f| f.index("fld") == Some(field) && f.index("iMeasureFld").is_none())
                    .and_then(|f| f.index("id"));
                let state = State {
                    chosen,
                    filter: filter.map(|f| (f, first.name.as_str(), id.as_str())),
                    bounds: years_of(first, field),
                    date1904: first.date1904,
                };
                write::set_state(&mut doc.root, &state);
            } else {
                let mut has_data = vec![false; first.cache.fields[field].shown_items().len()];
                for (_, pivot) in &own {
                    let found = items_with_data(pivot, data, field);
                    for (item, found) in pivot.fields[field].items.iter().zip(found) {
                        if let Some(has) = has_data.get_mut(item.item as usize) {
                            *has |= found;
                        }
                    }
                }
                let tabular = doc.root.path(&["data", "tabular"]);
                let falls =
                    tabular.and_then(|t| t.attr("sortOrder")).as_deref() == Some("descending");
                let shown = first.cache.fields[field].shown_items();
                let group = first.cache.fields[field].group.as_ref();
                let is_stepped = group.is_some_and(|g| matches!(g.kind, GroupKind::Steps(_)));
                let mut items: Vec<write::Item> = first.fields[field]
                    .items
                    .iter()
                    .filter(|i| (i.item as usize) < shown.len())
                    .map(|i| write::Item {
                        number: i.item,
                        chosen: first.is_chosen(field, i),
                        empty: i.gone || !has_data[i.item as usize],
                    })
                    .collect();
                items.sort_by(|a, b| {
                    let order = if is_stepped {
                        a.number.cmp(&b.number)
                    } else {
                        compare_items(&shown[a.number as usize], &shown[b.number as usize], false)
                    };
                    if falls { order.reverse() } else { order }
                });
                write::set_items(&mut doc.root, &items);
            }
            self.file.package.set(&link.part, doc.to_xml());
        }
        Ok(())
    }

    /// Slicers name a pivot table by its sheet and name, which follow it when these change.
    pub fn repoint_slicers(
        &mut self,
        sheet: usize,
        name: &str,
        new_sheet: usize,
        new_name: &str,
    ) -> Result<(), String> {
        let (id, new_id) = (self.sheet_id(sheet), self.sheet_id(new_sheet));
        for (part, _) in self.slicer_caches()? {
            let mut doc = self.document(&part)?;
            let mut changed = false;
            let mut repoint = |e: &mut Element, sheet: &str, pivot: &str| {
                let is_own = e.attr(sheet).as_deref() == Some(&*id)
                    && e.attr(pivot).is_some_and(|n| same_name(&unescape(n), name));
                if is_own {
                    e.set_attr(sheet, &new_id);
                    e.set_attr(pivot, &escape_text(new_name));
                    changed = true;
                }
            };
            let entries = doc.root.child_mut("pivotTables").into_iter();
            for entry in entries.flat_map(Element::elements_mut) {
                repoint(entry, "tabId", "name");
            }
            if let Some(state) = doc.root.child_mut("state") {
                repoint(state, "filterTabId", "filterPivotName");
            }
            if changed {
                self.file.package.set(&part, doc.to_xml());
            }
        }
        Ok(())
    }

    /// Takes a pivot table that goes away out of its slicers. One that filters nothing else goes too.
    pub fn drop_from_slicers(&mut self, sheet: usize, name: &str) -> Result<(), String> {
        let id = self.sheet_id(sheet);
        for (part, _) in self.slicer_caches()? {
            let mut doc = self.document(&part)?;
            let Some(entries) = doc.root.child_mut("pivotTables") else {
                continue;
            };
            let count = entries.elements().count();
            entries.retain_elements(|e| {
                e.attr("tabId").as_deref() != Some(&*id)
                    || e.attr("name")
                        .is_none_or(|n| !same_name(&unescape(n), name))
            });
            let left = entries.elements().count();
            if left == 0 && count > 0 {
                self.remove_slicer_cache(&part)?;
            } else if left < count {
                self.file.package.set(&part, doc.to_xml());
            }
        }
        Ok(())
    }

    /// The slicers whose own parts are on a sheet, and those that filter one of its tables.
    pub fn drop_slicers_of_sheet(&mut self, sheet: usize) -> Result<(), String> {
        if self.slicer_caches()?.is_empty() {
            return Ok(());
        }
        let book = self.settled_book()?;
        let own = &book.sheets[sheet];
        let mut names: Vec<(usize, String)> = Vec::new();
        for (index, other) in book.sheets.iter().enumerate() {
            for drawing in &other.drawings {
                let DrawingKind::Slicer(slicer) = &drawing.kind else {
                    continue;
                };
                let filters_own = match &slicer.targets {
                    Targets::Table(name) => own.tables.iter().any(|t| t.name == *name),
                    _ => false,
                };
                if index == sheet || filters_own {
                    names.push((index, slicer.name.clone()));
                }
            }
        }
        for (index, name) in names {
            self.delete_slicer(index, &name)?;
        }
        for pivot in self.pivot_places(sheet)?.iter() {
            self.drop_from_slicers(sheet, &pivot.name)?;
        }
        Ok(())
    }

    /// Removes slicers whose table or column is gone, and renames those whose column was. `before` is
    /// the workbook as it was, where a slicer may already have been without its data.
    pub fn settle_slicers(&mut self, before: &Workbook) -> Result<(), String> {
        let caches = self.slicer_caches()?;
        if caches.is_empty() {
            return Ok(());
        }
        let drawings = before.sheets.iter().flat_map(|s| &s.drawings);
        let lost: Vec<String> = drawings
            .filter_map(|d| match &d.kind {
                DrawingKind::Slicer(s) if s.targets == Targets::None => Some(s.cache_part.clone()),
                _ => None,
            })
            .collect();
        for (part, _) in caches {
            let mut doc = self.document(&part)?;
            let Some(own) = extension(&doc.root, "tableSlicerCache") else {
                continue;
            };
            let (table, column) = (own.index("tableId"), own.index("column"));
            match self.table_column(table, column)? {
                Some(name) => {
                    let name = escape_text(&name).into_owned();
                    if doc.root.attr("sourceName").as_deref() != Some(&*name) {
                        doc.root.set_attr("sourceName", &name);
                        self.file.package.set(&part, doc.to_xml());
                    }
                }
                None if lost.contains(&part) => {}
                None => self.remove_slicer_cache(&part)?,
            }
        }
        Ok(())
    }

    /// The name of a column by the numbers of its table and itself.
    fn table_column(
        &mut self,
        table: Option<usize>,
        column: Option<usize>,
    ) -> Result<Option<String>, String> {
        for sheet in 0..self.file.sheets.len() {
            for own in self.tables(sheet)? {
                let root = self.document(&own.part)?.root;
                if table.is_none() || root.index("id") != table {
                    continue;
                }
                let columns = root.child("tableColumns").into_iter();
                let mut columns = columns.flat_map(Element::elements);
                let found = columns.find(|c| c.index("id") == column);
                return Ok(found.and_then(|c| c.attr("name")).map(unescape));
            }
        }
        Ok(None)
    }

    /// Removes one of the parts with what is known of it: its relationship and its entry in a list.
    fn remove_listed(&mut self, sheet: Option<usize>, part: &str) -> Result<(), String> {
        let owner = match sheet {
            Some(sheet) => self.file.sheets[sheet].part.clone(),
            None => self.file.workbook_part.clone(),
        };
        for link in self.file.package.relationships(&owner)? {
            if link.target != part {
                continue;
            }
            self.file.package.remove_relationship(&owner, &link.id)?;
            let root = match sheet {
                Some(sheet) => &mut self.xml_mut(sheet)?.doc.root,
                None => {
                    self.workbook_changed = true;
                    &mut self.file.workbook.root
                }
            };
            write::remove_entries(root, &link.id);
        }
        self.file.package.remove(part);
        Ok(())
    }

    /// Takes boxes off the sheets: those with this name, or all of one cache.
    fn remove_views(
        &mut self,
        is_gone: impl Fn(&str, Option<String>) -> bool,
    ) -> Result<(), String> {
        for sheet in 0..self.file.sheets.len() {
            let owner = self.file.sheets[sheet].part.clone();
            let links = self.file.package.relationships(&owner)?;
            let mut names: Vec<String> = Vec::new();
            for link in &links {
                if link.external || !matches!(link.kind.as_str(), "slicer" | "timeline") {
                    continue;
                }
                let mut doc = self.document(&link.target)?;
                let count = names.len();
                doc.root.retain_elements(|e| {
                    let name = unescape(e.attr("name").unwrap_or_default());
                    let goes = is_gone(&name, e.attr("cache"));
                    if goes {
                        names.push(name);
                    }
                    !goes
                });
                if names.len() == count {
                    continue;
                }
                if doc.root.elements().next().is_none() {
                    self.remove_listed(Some(sheet), &link.target)?;
                } else {
                    self.file.package.set(&link.target, doc.to_xml());
                }
            }
            if names.is_empty() {
                continue;
            }
            for link in links.iter().filter(|l| l.kind == "drawing" && !l.external) {
                let mut doc = self.document(&link.target)?;
                doc.root.retain_elements(|e| {
                    let own = slicer_name(e);
                    own.is_none_or(|own| !names.iter().any(|n| same_name(n, &own)))
                });
                self.file.package.set(&link.target, doc.to_xml());
            }
        }
        Ok(())
    }

    fn remove_slicer_cache(&mut self, part: &str) -> Result<(), String> {
        let name = self.document(part)?.root.attr("name");
        self.remove_views(|_, cache| cache.is_some() && cache == name)?;
        if let Some(name) = &name {
            self.set_name(name, None, None)?;
        }
        self.remove_listed(None, part)
    }

    /// Deletes a slicer or timeline with its box. What it hid in a field that is nowhere else in the
    /// pivot table is shown again.
    pub fn delete_slicer(&mut self, sheet: usize, name: &str) -> Result<(), String> {
        let book = self.settled_book()?;
        let all = book.sheets.iter().flat_map(|s| &s.drawings);
        let slicers: Vec<&Slicer> = all
            .filter_map(|d| match &d.kind {
                DrawingKind::Slicer(slicer) => Some(&**slicer),
                _ => None,
            })
            .collect();
        let own = slicers.iter().find(|s| same_name(&s.name, name));
        let Some(own) = own.filter(|s| !s.cache_part.is_empty()) else {
            // Without its parts there is only the box.
            return self.remove_boxes(sheet, name);
        };
        let shared = slicers.iter().filter(|s| s.cache_part == own.cache_part);
        if shared.count() > 1 {
            return self.remove_views(|n, _| same_name(n, name));
        }
        let links = self.slicer_links()?;
        let link = links.into_iter().find(|l| l.part == own.cache_part);
        self.remove_slicer_cache(&own.cache_part)?;
        match link {
            Some(link) => self.release(&link.field, &link.pivots),
            None => Ok(()),
        }
    }

    fn remove_boxes(&mut self, sheet: usize, name: &str) -> Result<(), String> {
        let part = self.drawing_part(sheet)?;
        let mut doc = self.document(&part)?;
        doc.root
            .retain_elements(|e| slicer_name(e).is_none_or(|own| !same_name(&own, name)));
        self.file.package.set(&part, doc.to_xml());
        Ok(())
    }

    /// Shows everything again in pivot tables that a slicer no longer filters, for a field that
    /// nobody could choose from otherwise.
    fn release(&mut self, field: &str, pivots: &[(usize, String)]) -> Result<(), String> {
        for (sheet, name) in pivots {
            let book = self.settled_book()?;
            let mut own = book.sheets[*sheet].pivots.iter();
            let Some(pivot) = own.find(|p| same_name(&p.name, name)).cloned() else {
                continue;
            };
            let Some(at) = pivot.cache.field(field) else {
                continue;
            };
            let mut without = Pivot::clone(&pivot);
            let_go(&mut without, at);
            if without == *pivot || pivot.why_fixed().is_some() {
                continue;
            }
            let clear = |p: &mut Pivot| {
                if let Some(at) = p.cache.field(field) {
                    let_go(p, at);
                }
            };
            self.revise_pivot(&book, (*sheet, pivot), None, false, &Wish::default(), clear)?;
        }
        Ok(())
    }

    /// The slicer or timeline with this name or caption.
    fn find_slicer(book: &Workbook, name: &str) -> Result<Slicer, String> {
        let drawings = book.sheets.iter().flat_map(|s| &s.drawings);
        let all: Vec<&Slicer> = drawings
            .filter_map(|d| match &d.kind {
                DrawingKind::Slicer(slicer) => Some(&**slicer),
                _ => None,
            })
            .collect();
        if let Some(own) = all.iter().find(|s| same_name(&s.name, name)) {
            return Ok((*own).clone());
        }
        let mut titled = all.iter().filter(|s| same_name(&s.caption, name));
        if let (Some(own), None) = (titled.next(), titled.next()) {
            return Ok((*own).clone());
        }
        let names: Vec<String> = all.iter().map(|s| s.name.clone()).collect();
        Err(if names.is_empty() {
            "The workbook has no slicers or timelines.".into()
        } else {
            format!("There is no slicer \"{name}\". There are {}.", list(&names))
        })
    }

    pub fn slice(&mut self, action: &Action) -> Result<String, String> {
        let Action::Slice {
            slicer: name,
            select,
            from,
            to,
            clear,
            overwrite,
        } = action
        else {
            return Err("This does not choose in a slicer.".into());
        };
        let book = self.settled_book()?;
        let slicer = Self::find_slicer(&book, name)?;
        if let Some(reason) = &slicer.obstacle {
            return Err(format!("Nothing can be chosen in it here. {reason}"));
        }
        let given = [select.is_some(), from.is_some() || to.is_some(), *clear];
        if given.iter().filter(|g| **g).count() != 1 {
            return Err(
                "Give \"select\" for a slicer, \"from\" and \"to\" for a timeline, or \"clear\": true.".into(),
            );
        }
        let mut wish = FieldWish::default();
        match &slicer.face {
            Face::Timeline(line) => {
                if select.is_some() {
                    return Err(format!(
                        "\"{name}\" is a timeline. Give the days as \"from\" and \"to\"."
                    ));
                }
                let day = |label: &Option<Label>, default: f64| match label {
                    Some(label) => date(label, line.date1904),
                    None => Ok(default),
                };
                let (first, last) = (day(from, line.first)?, day(to, line.end - 1.0)?);
                if first > last {
                    return Err("\"from\" is after \"to\".".into());
                }
                let filter = FilterWish {
                    by: "date".into(),
                    is: Some("between".into()),
                    value: Some(date_text(first, line.date1904)),
                    and: Some(date_text(last, line.date1904)),
                    ..FilterWish::default()
                };
                let filter = (!clear).then(|| FilterWishes::One(Box::new(filter)));
                wish.filter = Some(filter);
            }
            Face::Buttons(_) => {
                if !clear && select.is_none() {
                    return Err(format!(
                        "\"{name}\" is a slicer. Give the items to show as \"select\"."
                    ));
                }
                wish.show = Some(select.clone().unwrap_or_default());
            }
        }
        match &slicer.targets {
            Targets::None => return Err("It filters nothing.".into()),
            Targets::Table(table) => {
                let labels = select.as_deref().unwrap_or_default();
                self.filter_table(&book, table, &slicer.field, labels)?;
            }
            Targets::Pivots(pivots) => {
                let first = &pivots[0];
                let sheet = self.find_sheet(&first.sheet)?;
                let own = find_pivot(&book, &first.name, Some(sheet))?;
                let mut wishes = Wish::default();
                wishes.fields.insert(slicer.field.clone(), wish);
                self.revise_pivot(&book, own, None, *overwrite, &wishes, |_| {})?;
            }
        }
        let now = Self::find_slicer(&self.file.read()?, &slicer.name)?;
        Ok(format!("Changed the {}.", now.describe()))
    }

    pub fn add_slicer(&mut self, action: &Action) -> Result<String, String> {
        let Action::AddSlicer {
            pivot,
            table,
            field,
            timeline,
            sheet,
            at,
            caption,
            columns,
            style,
            width,
            height,
        } = action
        else {
            return Err("This does not add a slicer.".into());
        };
        let book = self.settled_book()?;
        let own_sheet = sheet.as_ref().map(|s| self.find_sheet(s)).transpose()?;
        // What it filters, where that stands, and what its cache says.
        let mut filtered = None;
        let (place, area, kind, field, cache) = match (pivot, table) {
            (Some(name), None) => {
                let (place, pivot) = find_pivot(&book, name, own_sheet)?;
                if let Some(reason) = pivot.why_fixed() {
                    return Err(format!(
                        "This pivot table cannot have a slicer here. {reason}"
                    ));
                }
                let kind = if *timeline {
                    Kind::Timeline
                } else {
                    Kind::Pivot
                };
                let field = self.sliceable(&book, &pivot, field, *timeline)?;
                let number = self.cache_number(&pivot.cache.part)?;
                let own = PivotName {
                    sheet: book.sheets[place].name.clone(),
                    name: pivot.name.clone(),
                };
                let name = self.cache_name(kind, &field)?;
                let mut doc = write::new_cache(kind, &name, &field, number);
                write::set_pivots(&mut doc.root, &[(self.sheet_id(place), own)]);
                filtered = Some(pivot.name.clone());
                (place, pivot.frame().whole(), kind, field, (name, doc))
            }
            (None, Some(name)) => {
                if *timeline {
                    return Err("A timeline filters pivot tables, not tables.".into());
                }
                let sheets = book.sheets.iter().enumerate();
                let mut tables = sheets.flat_map(|(i, s)| s.tables.iter().map(move |t| (i, t)));
                let found = tables.find(|(_, t)| same_name(&t.name, name));
                let (place, table) =
                    found.ok_or_else(|| format!("There is no table \"{name}\"."))?;
                let column = table.columns.iter().position(|c| same_name(c, field));
                let column = column.ok_or_else(|| {
                    format!(
                        "The table has no column \"{field}\". It has {}.",
                        list(&table.columns)
                    )
                })?;
                if table.header_rows == 0 {
                    return Err("A table needs its header row for a slicer.".into());
                }
                let field = table.columns[column].clone();
                let name = self.cache_name(Kind::Table, &field)?;
                let id = table.column_ids.get(column).copied().unwrap_or(column + 1);
                let doc = write::new_table_cache(&name, &field, table.id, id);
                (place, table.area, Kind::Table, field, (name, doc))
            }
            _ => return Err("Say what it filters with \"pivot\" or \"table\".".into()),
        };
        let (cache_name, doc) = cache;
        let package = &mut self.file.package;
        let part = package.free_name(kind.cache_stem(), "xml");
        package.add_part(&part, kind.cache_type(), doc.to_xml())?;
        let owner = self.file.workbook_part.clone();
        let link = self
            .file
            .package
            .add_relationship(&owner, kind.cache_link(), &part)?;
        let attribute = self.relationship_attribute();
        self.workbook_changed = true;
        let root = &mut self.file.workbook.root;
        write::add_cache_entry(root, kind, &attribute, &link);
        self.set_name(&cache_name, None, Some("#N/A"))?;

        let drawings = book.sheets.iter().flat_map(|s| &s.drawings);
        let names: Vec<&str> = drawings
            .filter_map(|d| match &d.kind {
                DrawingKind::Slicer(slicer) => Some(slicer.name.as_str()),
                _ => None,
            })
            .collect();
        let name = free(&field, " ", |n| names.iter().any(|t| same_name(t, n)));
        let caption = caption.as_deref().unwrap_or(&field);
        let default = if *timeline {
            TIMELINE_SIZE
        } else {
            SLICER_SIZE
        };
        let size = (width.unwrap_or(default.0), height.unwrap_or(default.1));
        let is_fine = |v: f64| (20.0..=10_000.0).contains(&v);
        if !is_fine(size.0) || !is_fine(size.1) {
            return Err("\"width\" and \"height\" are points between 20 and 10000.".into());
        }
        let at = match at {
            Some(at) => {
                let own = Some(book.sheets[place].name.clone());
                Some(self.place(at, &own)?)
            }
            None => None,
        };
        let sheet = at.map_or(place, |a| a.0);
        self.add_view(sheet, kind, &name, &cache_name, caption)?;
        self.add_box(
            &book,
            (sheet, at.map(|a| a.1)),
            (place, area),
            kind,
            &name,
            size,
        )?;
        if columns.is_some() || style.is_some() {
            self.change_slicer_view(&name, |e| look(e, *columns, None, style.as_deref()))?;
        }
        if let Some(name) = filtered {
            // The pivot table lists the items of the field from now on, and gives them to the slicer.
            self.revise_again(place, &name)?;
        }
        let what = if *timeline { "timeline" } else { "slicer" };
        Ok(format!(
            "Added the {what} \"{name}\" to sheet \"{}\".",
            self.sheet_name(sheet)
        ))
    }

    /// Works out a pivot table once more after what it is connected to changed.
    fn revise_again(&mut self, sheet: usize, name: &str) -> Result<(), String> {
        let book = self.settled_book()?;
        let own = find_pivot(&book, name, Some(sheet))?;
        self.revise_pivot(&book, own, None, false, &Wish::default(), |_| {})?;
        Ok(())
    }

    /// The name of a field that a slicer or timeline can filter by.
    fn sliceable(
        &mut self,
        book: &Workbook,
        pivot: &Pivot,
        name: &str,
        timeline: bool,
    ) -> Result<String, String> {
        let found = pivot.field(name);
        let names = pivot.cache.fields.iter().filter(|f| f.formula.is_none());
        let names: Vec<String> = names.map(|f| f.name.to_string()).collect();
        let field = found
            .filter(|f| pivot.cache.fields[*f].formula.is_none())
            .ok_or_else(|| {
                format!(
                    "There is no field \"{name}\" to filter by. The fields are {}.",
                    list(&names)
                )
            })?;
        let own = &pivot.cache.fields[field];
        if timeline && !(own.is_stored && self.field_has_dates(book, pivot, field)?) {
            return Err(format!("\"{name}\" has no dates, which a timeline needs."));
        }
        let own_kind = |l: &SlicerLink| l.is_timeline == timeline && same_name(&l.field, &own.name);
        for link in self.slicer_links()? {
            let is_here = link.pivots.iter().any(|(_, n)| same_name(n, &pivot.name));
            if own_kind(&link) && is_here {
                return Err(format!(
                    "The pivot table already has a {} for \"{name}\".",
                    if timeline { "timeline" } else { "slicer" }
                ));
            }
        }
        Ok(own.name.to_string())
    }

    /// The number that slicers know the data of a pivot table by.
    fn cache_number(&mut self, part: &str) -> Result<usize, String> {
        let owner = self.file.workbook_part.clone();
        let mut free = 1;
        for link in self.file.package.relationships(&owner)? {
            if link.kind == "pivotCacheDefinition" && !link.external {
                let root = self.document(&link.target)?.root;
                let own = extension(&root, "pivotCacheDefinition");
                let number = own.and_then(|e| e.index("pivotCacheId")).unwrap_or(0);
                free = free.max(number.min(1 << 30) + 1);
            }
        }
        let mut doc = self.document(part)?;
        let number = write::cache_number(&mut doc.root, free);
        self.file.package.set(part, doc.to_xml());
        Ok(number)
    }

    /// A free name for the choices of a field, which is a defined name as well.
    fn cache_name(&mut self, kind: Kind, field: &str) -> Result<String, String> {
        let mut taken: Vec<String> = Vec::new();
        let names = self.file.workbook.root.child("definedNames").into_iter();
        taken.extend(
            names
                .flat_map(Element::elements)
                .filter_map(|n| n.attr("name")),
        );
        for (part, _) in self.slicer_caches()? {
            taken.extend(self.document(&part)?.root.attr("name"));
        }
        let stem = match kind {
            Kind::Timeline => "NativeTimeline_",
            _ => "Slicer_",
        };
        let letter = |c: char| if c.is_alphanumeric() { c } else { '_' };
        let field: String = field.chars().take(200).map(letter).collect();
        let is_taken = |n: &str| taken.iter().any(|t| same_name(t, n));
        Ok(free(&format!("{stem}{field}"), "", is_taken))
    }

    /// Adds a box to the list of its sheet, which gets one when it has none of this kind.
    fn add_view(
        &mut self,
        sheet: usize,
        kind: Kind,
        name: &str,
        cache: &str,
        caption: &str,
    ) -> Result<(), String> {
        let owner = self.file.sheets[sheet].part.clone();
        self.xml(sheet)?;
        // Slicers of tables and of pivot tables are in lists of their own.
        let links = self.file.package.relationships(&owner)?;
        let known = links.into_iter().find(|l| {
            let root = &self.file.sheets[sheet].xml.as_ref().map(|x| &x.doc.root);
            !l.external
                && l.full_kind == kind.view_link()
                && root.is_some_and(|r| write::has_view_entry(r, kind, &l.id))
        });
        let part = match known {
            Some(link) => link.target,
            None => {
                let package = &mut self.file.package;
                let part = package.free_name(kind.view_stem(), "xml");
                package.add_part(&part, kind.view_type(), write::new_views(kind).to_xml())?;
                let id = package.add_relationship(&owner, kind.view_link(), &part)?;
                let attribute = self.link_attribute(sheet)?;
                let root = &mut self.xml_mut(sheet)?.doc.root;
                write::add_view_entry(root, kind, &attribute, &id);
                part
            }
        };
        let mut doc = self.document(&part)?;
        let prefix = doc.root.prefix().to_owned();
        let view = write::new_view(kind, &prefix, name, cache, caption);
        doc.root.push(view);
        self.file.package.set(&part, doc.to_xml());
        Ok(())
    }

    /// Draws a new box: in a cell, or beside what it filters where nothing else is drawn.
    fn add_box(
        &mut self,
        book: &Workbook,
        (sheet, at): (usize, Option<Area>),
        (place, area): (usize, Area),
        kind: Kind,
        name: &str,
        (width, height): (f64, f64),
    ) -> Result<(), String> {
        let own = &book.sheets[sheet];
        let metrics = Metrics::new(book, own);
        let (x, y) = match at {
            Some(at) => (metrics.x(at.left), metrics.y(at.top)),
            None => {
                let start = if place == sheet { area.right + 1 } else { 0 };
                let mut x = metrics.x(start) + MARGIN;
                let y = metrics.y(area.top);
                let rects = own
                    .drawings
                    .iter()
                    .map(|d| drawing_rect(&metrics, &d.anchor));
                let mut rects: Vec<(f64, f64, f64, f64)> = rects.collect();
                rects.sort_by(|a, b| a.0.total_cmp(&b.0));
                for (left, top, w, h) in rects {
                    let is_beside = left + w <= x || left >= x + width;
                    let is_apart = top + h <= y || top >= y + height;
                    if !is_beside && !is_apart {
                        x = left + w + MARGIN;
                    }
                }
                (x, y)
            }
        };
        let part = self.drawing_part(sheet)?;
        let mut doc = self.document(&part)?;
        let mut anchor = new_anchor(
            write::drawing(kind, name),
            (0, 0),
            (0.0, 0.0),
            (width, height),
        );
        drawings::number(&mut anchor, &doc.root, name, name);
        let place = Place {
            x,
            y,
            width,
            height,
        };
        drawings::put(&mut anchor, &metrics, &place, true);
        doc.root.push(anchor);
        self.file.package.set(&part, doc.to_xml());
        Ok(())
    }

    /// Changes the settings of a box, wherever it is.
    fn change_slicer_view(
        &mut self,
        name: &str,
        change: impl FnOnce(&mut Element) -> Result<(), String>,
    ) -> Result<(), String> {
        for sheet in 0..self.file.sheets.len() {
            let owner = self.file.sheets[sheet].part.clone();
            for link in self.file.package.relationships(&owner)? {
                if link.external || !matches!(link.kind.as_str(), "slicer" | "timeline") {
                    continue;
                }
                let mut doc = self.document(&link.target)?;
                let is_own = |e: &&mut Element| {
                    e.attr("name")
                        .is_some_and(|n| same_name(&unescape(n), name))
                };
                let Some(own) = doc.root.elements_mut().find(is_own) else {
                    continue;
                };
                change(own)?;
                self.file.package.set(&link.target, doc.to_xml());
                return Ok(());
            }
        }
        Err(format!("The file is missing the settings of \"{name}\"."))
    }

    pub fn change_slicer(&mut self, action: &Action) -> Result<String, String> {
        let Action::ChangeSlicer {
            slicer: name,
            caption,
            show_caption,
            columns,
            row_height,
            style,
            level,
            pivots,
        } = action
        else {
            return Err("This does not change a slicer.".into());
        };
        let book = self.settled_book()?;
        let slicer = Self::find_slicer(&book, name)?;
        if let Some(pivots) = pivots {
            self.connect_slicer(&book, &slicer, pivots)?;
        }
        let is_timeline = slicer.is_timeline();
        if is_timeline && (columns.is_some() || row_height.is_some()) {
            return Err("A timeline has no \"columns\" or \"row_height\".".into());
        }
        let level = match level {
            Some(_) if !is_timeline => return Err("Only a timeline has a \"level\".".into()),
            Some(level) => Some(
                Level::parse(level)
                    .ok_or("\"level\" is \"years\", \"quarters\", \"months\", or \"days\".")?,
            ),
            None => None,
        };
        self.change_slicer_view(&slicer.name, |e| {
            if let Some(caption) = caption {
                e.set_attr("caption", &escape_text(caption));
            }
            if let Some(show) = show_caption {
                let attribute = if is_timeline {
                    "showHeader"
                } else {
                    "showCaption"
                };
                e.set_attr(attribute, if *show { "1" } else { "0" });
            }
            if let Some(level) = level {
                e.set_attr("level", &level.number().to_string());
                e.set_attr("selectionLevel", &level.number().to_string());
            }
            look(e, *columns, *row_height, style.as_deref())
        })?;
        let now = Self::find_slicer(&self.file.read()?, &slicer.name)?;
        Ok(format!("Changed the {}.", now.describe()))
    }

    /// The pivot table with this name, which can start with that of its sheet, as in `Sheet1!Sales`.
    fn pivot_called(&self, book: &Workbook, name: &str) -> Result<(usize, Arc<Pivot>), String> {
        if let Some((sheet, own)) = name.rsplit_once('!')
            && let Ok(sheet) = self.find_sheet(sheet)
        {
            return find_pivot(book, own, Some(sheet));
        }
        find_pivot(book, name, None)
    }

    /// Makes a slicer filter exactly these pivot tables, which have to share their data.
    fn connect_slicer(
        &mut self,
        book: &Workbook,
        slicer: &Slicer,
        names: &[String],
    ) -> Result<(), String> {
        let Targets::Pivots(old) = &slicer.targets else {
            return Err("Only a slicer of a pivot table can filter other pivot tables.".into());
        };
        if names.is_empty() || names.len() > MAX_PIVOTS {
            return Err("Name at least one pivot table, or delete the slicer.".into());
        }
        let first = self.find_sheet(&old[0].sheet)?;
        let (_, own) = find_pivot(book, &old[0].name, Some(first))?;
        let mut new: Vec<(usize, PivotName)> = Vec::new();
        for name in names {
            let (sheet, pivot) = self.pivot_called(book, name)?;
            if let Some(reason) = pivot.why_fixed() {
                return Err(format!(
                    "\"{}\" cannot be filtered here. {reason}",
                    pivot.name
                ));
            }
            let entry = PivotName {
                sheet: book.sheets[sheet].name.clone(),
                name: pivot.name.clone(),
            };
            if new.iter().any(|n| n.1 == entry) {
                continue;
            }
            new.push((sheet, entry));
            // Those that joined before may use the same data by now.
            let book = self.settled_book()?;
            let joining = find_pivot(&book, &pivot.name, Some(sheet))?;
            self.share_data(&book, joining, &own)?;
        }
        let gone = old.iter().filter(|o| !new.iter().any(|n| n.1 == **o));
        let gone: Vec<(usize, String)> = gone
            .map(|o| Ok((self.find_sheet(&o.sheet)?, o.name.clone())))
            .collect::<Result<_, String>>()?;
        // One that was there before comes first, and gives the others its choices.
        new.sort_by_key(|n| !old.contains(&n.1));
        let keeps = old.contains(&new[0].1);
        let mut entries: Vec<(String, PivotName)> = new
            .iter()
            .map(|(sheet, name)| (self.sheet_id(*sheet), name.clone()))
            .collect();
        let write = |editor: &mut Self, entries: &[(String, PivotName)]| {
            let mut doc = editor.document(&slicer.cache_part)?;
            write::set_pivots(&mut doc.root, entries);
            editor.file.package.set(&slicer.cache_part, doc.to_xml());
            Ok::<(), String>(())
        };
        if !keeps {
            // The one that leaves hands its choices over first.
            entries.push((self.sheet_id(first), old[0].clone()));
            write(self, &entries)?;
            self.revise_again(first, &old[0].name)?;
            entries.pop();
        }
        write(self, &entries)?;
        self.revise_again(new[0].0, &new[0].1.name)?;
        self.release(&slicer.field, &gone)
    }
}

/// The settings that slicers and timelines share.
fn look(
    e: &mut Element,
    columns: Option<u32>,
    row_height: Option<f64>,
    style: Option<&str>,
) -> Result<(), String> {
    if let Some(columns) = columns {
        if !(1..=MAX_COLUMNS).contains(&columns) {
            return Err(format!("\"columns\" is a number from 1 to {MAX_COLUMNS}."));
        }
        e.set_attr("columnCount", &columns.to_string());
    }
    if let Some(height) = row_height {
        if !(6.0..=400.0).contains(&height) {
            return Err("\"row_height\" is a number of points from 6 to 400.".into());
        }
        e.set_attr("rowHeight", &write::row_height(height).to_string());
    }
    if let Some(style) = style {
        let known = style.trim_start_matches("Time").strip_prefix("SlicerStyle");
        let number = known.and_then(|k| {
            let of = |name: &str, most: u32| {
                let number: u32 = k.strip_prefix(name)?.parse().ok()?;
                (1..=most).contains(&number).then_some(())
            };
            of("Light", 6)
                .or_else(|| of("Dark", 6))
                .or_else(|| of("Other", 2))
        });
        if number.is_none() {
            return Err(format!(
                "There is no slicer style \"{style}\". Use names such as \"SlicerStyleLight2\" or \"SlicerStyleDark1\"."
            ));
        }
        e.set_attr("style", style);
    }
    Ok(())
}
