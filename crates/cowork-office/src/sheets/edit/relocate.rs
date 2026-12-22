//! Moving cells, and everything that has to follow them.

use std::collections::{BTreeMap, HashSet};

use super::structure::{bounds, move_notes};
use super::{Editor, element};
use crate::sheets::formula::rewrite::{Reader, Relocation, has_relative, wrapping_shift};
use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS, cell_name};
use crate::sheets::sheet_xml::ORDER;
use crate::sheets::xml::Element;

/// Lists of a sheet, old ones and extensions, that hold rules or small charts for some cells.
const EXTENDED: &[&str] = &[
    "conditionalFormattings",
    "dataValidations",
    "sparklineGroups",
];

#[derive(Clone, Copy)]
struct Cut {
    source: usize,
    target: usize,
    from: Area,
    to: Area,
}

impl Cut {
    fn is_same_sheet(self) -> bool {
        self.source == self.target
    }

    fn moved(self, area: Area) -> Area {
        let row = |row: u32| row - self.from.top + self.to.top;
        let col = |col: u32| col - self.from.left + self.to.left;
        Area {
            top: row(area.top),
            bottom: row(area.bottom),
            left: col(area.left),
            right: col(area.right),
        }
    }

    /// Where a cell of the first sheet is on the same sheet, or none when it is gone from there.
    fn place(self, row: u32, col: u32) -> Option<(u32, u32)> {
        if self.from.contains(row, col) {
            let area = self.moved(Area::cell(row, col));
            return self.is_same_sheet().then_some((area.top, area.left));
        }
        let is_replaced = self.is_same_sheet() && self.to.contains(row, col);
        (!is_replaced).then_some((row, col))
    }

    /// Moves areas in attributes, such as those of a filter and how it is sorted.
    fn move_refs(self, root: &mut Element) {
        root.walk_mut(&mut |e| {
            let area = e.attr("ref").and_then(|r| Area::parse(&r));
            if let Some(area) = area.filter(|a| self.from.covers(*a)) {
                e.set_attr("ref", &self.moved(area).to_string());
            }
        });
    }
}

/// Something on a sheet that belongs to cells which go to another place.
enum Piece {
    Format(Element),
    Check(Element),
    /// A newer rule or a small chart, inside the lists it was in.
    Extended {
        lists: Vec<Element>,
        item: Element,
    },
}

fn areas_of(item: &Element) -> Option<String> {
    item.attr("sqref")
        .or_else(|| item.child("sqref").map(Element::text))
}

fn set_areas(item: &mut Element, areas: &[Area]) {
    let areas: Vec<String> = areas.iter().map(Area::to_string).collect();
    let areas = areas.join(" ");
    if item.attr("sqref").is_some() {
        item.set_attr("sqref", &areas);
    } else if let Some(place) = item.child_mut("sqref") {
        place.set_text(&areas);
    }
}

fn change_formulas(item: &mut Element, change: impl Fn(&str) -> String) {
    item.walk_mut(&mut |e| {
        let is_formula = matches!(e.local(), "formula" | "formula1" | "formula2" | "f");
        if is_formula && e.elements().next().is_none() {
            let old = e.text();
            let new = change(&old);
            if new != old {
                e.set_text(&new);
            }
        }
    });
}

/// Changes a formula, given whether it moves and how many rows and columns share it.
type Follow<'a> = dyn Fn(&str, bool, (u32, u32)) -> String + 'a;

/// Splits what belongs to some cells into the part that stays and the part that goes along.
struct Splitter<'a> {
    cut: Cut,
    sheet: usize,
    follow: &'a Follow<'a>,
}

impl Splitter<'_> {
    fn split(&self, item: &Element) -> (Option<Element>, Option<Element>) {
        let Some(list) = areas_of(item) else {
            let mut item = item.clone();
            change_formulas(&mut item, |f| (self.follow)(f, false, (0, 0)));
            return (Some(item), None);
        };
        let areas: Vec<Area> = list.split_whitespace().filter_map(Area::parse).collect();
        let Some(old) = bounds(&list) else {
            return (Some(item.clone()), None);
        };
        let mut stays = areas.clone();
        let mut goes = Vec::new();
        if self.sheet == self.cut.source {
            goes = areas
                .iter()
                .filter_map(|a| a.intersect(self.cut.from))
                .collect();
            stays = without(&stays, self.cut.from);
        }
        if self.sheet == self.cut.target {
            stays = without(&stays, self.cut.to);
        }
        // Formulas are written for the first cell, which can be another one now.
        let part = |areas: &[Area], moves: bool| {
            let new = areas.iter().copied().reduce(Area::union)?;
            let by = |a: u32, b: u32| i64::from(a) - i64::from(b);
            let (rows, cols) = (by(new.top, old.top), by(new.left, old.left));
            let spread = (new.rows() - 1, new.cols() - 1);
            let mut item = item.clone();
            change_formulas(&mut item, |f| {
                let moved = wrapping_shift(f, rows, cols);
                (self.follow)(&moved, moves, spread)
            });
            Some(item)
        };
        let stay = part(&stays, false).map(|mut item| {
            if stays != areas {
                set_areas(&mut item, &stays);
            }
            item
        });
        let go = part(&goes, true).map(|mut item| {
            let moved: Vec<Area> = goes.iter().map(|a| self.cut.moved(*a)).collect();
            set_areas(&mut item, &moved);
            item
        });
        (stay, go)
    }

    /// Splits each item of a list, and returns those that go along with whether a part of them stays.
    fn split_all(
        &self,
        list: &mut Element,
        wanted: impl Fn(&Element) -> bool,
    ) -> Vec<(Element, bool)> {
        let mut going = Vec::new();
        for item in list.elements_mut().filter(|e| wanted(e)) {
            match self.split(item) {
                (None, Some(go)) if self.cut.is_same_sheet() => *item = go,
                (stay, go) => {
                    going.extend(go.map(|go| (go, stay.is_some())));
                    match stay {
                        Some(stay) => *item = stay,
                        None => item.name.clear(),
                    }
                }
            }
        }
        list.retain_elements(|e| !e.name.is_empty());
        going
    }

    /// Follows the move in all rules of a sheet and takes out those that go along.
    fn split_sheet(&self, root: &mut Element) -> Vec<Piece> {
        let mut pieces = Vec::new();
        // Data bars have a second half among the extensions, which they know by a number.
        let mut linked = HashSet::new();
        root.walk(&mut |e| {
            if e.local() == "id" && e.elements().next().is_none() {
                linked.insert(e.text());
            }
        });
        for (mut item, is_split) in self.split_all(root, |e| e.local() == "conditionalFormatting") {
            if is_split {
                let rules = item.elements_mut();
                rules.for_each(|rule| rule.remove_all("extLst"));
            }
            pieces.push(Piece::Format(item));
        }
        if let Some(checks) = root.child_mut("dataValidations") {
            let going = self.split_all(checks, |_| true);
            pieces.extend(going.into_iter().map(|(item, _)| Piece::Check(item)));
        }
        let Some(extensions) = root.child_mut("extLst") else {
            return pieces;
        };
        let mut used = linked.clone();
        for ext in extensions.elements_mut() {
            let shell = ext.clone();
            for list in ext.elements_mut().filter(|l| EXTENDED.contains(&l.local())) {
                let lists = vec![empty(&shell), empty(list)];
                if list.local() == "sparklineGroups" {
                    for group in list.elements_mut() {
                        let own = empty(group);
                        let Some(items) = group.child_mut("sparklines") else {
                            continue;
                        };
                        let mut lists = lists.clone();
                        lists.extend([own, empty(items)]);
                        for (item, _) in self.split_all(items, |_| true) {
                            let lists = lists.clone();
                            pieces.push(Piece::Extended { lists, item });
                        }
                    }
                    list.retain_elements(|group| {
                        let items = group.child("sparklines");
                        items.is_none_or(|i| i.elements().next().is_some())
                    });
                    continue;
                }
                for (mut item, is_split) in self.split_all(list, |_| true) {
                    let rules = item.elements_mut().filter(|e| e.local() == "cfRule");
                    let mut is_half = false;
                    for rule in rules.filter(|_| is_split) {
                        if let Some(id) = rule.attr("id") {
                            is_half |= linked.contains(&id);
                            rule.set_attr("id", &free_id(&id, &mut used));
                        }
                    }
                    if !is_half {
                        let lists = lists.clone();
                        pieces.push(Piece::Extended { lists, item });
                    }
                }
            }
            ext.retain_elements(|list| {
                !EXTENDED.contains(&list.local()) || list.elements().next().is_some()
            });
            if ext.elements().next().is_none() && shell.elements().next().is_some() {
                ext.name.clear();
            }
        }
        extensions.retain_elements(|e| !e.name.is_empty());
        if extensions.elements().next().is_none() {
            root.remove_all("extLst");
        }
        pieces
    }
}

/// An element without what is in it.
fn empty(e: &Element) -> Element {
    let mut e = e.clone();
    e.children.clear();
    e
}

/// A number like `{…-000000000001}` that no other rule has.
fn free_id(old: &str, used: &mut HashSet<String>) -> String {
    let start = old.rfind('-').map_or(0, |i| i + 1);
    let ids = (1..).map(|n| format!("{}{n:012X}}}", &old[..start]));
    let mut free = ids.filter(|id| used.insert(id.clone()));
    free.next().unwrap_or_default()
}

fn without(areas: &[Area], cut: Area) -> Vec<Area> {
    let left = areas.iter().flat_map(|a| super::objects::subtract(*a, cut));
    left.collect()
}

/// Puts a rule or small chart where it belongs on its new sheet.
fn put_piece(root: &mut Element, piece: Piece) {
    match piece {
        Piece::Format(item) => root.insert_ordered(item, ORDER),
        Piece::Check(item) => root.ensure_ordered("dataValidations", ORDER).push(item),
        Piece::Extended { lists, item } => {
            let mut parent = root.ensure_ordered("extLst", ORDER);
            for (depth, shell) in lists.iter().enumerate() {
                let is_same = |e: &Element| match depth {
                    0 => e.attr("uri") == shell.attr("uri"),
                    1 => e.local() == shell.local(),
                    // A small chart keeps a group of its own, with its look.
                    _ => false,
                };
                let known = parent.elements().position(is_same);
                let at = known.unwrap_or_else(|| {
                    parent.push(shell.clone());
                    parent.elements().count() - 1
                });
                parent = parent.elements_mut().nth(at).expect("just added");
            }
            parent.push(item);
        }
    }
}

fn update_counts(root: &mut Element) {
    root.walk_mut(&mut |e| {
        if e.local() == "dataValidations" {
            let count = e.elements().count();
            e.set_attr("count", &count.to_string());
        }
    });
    if root
        .child("dataValidations")
        .is_some_and(|e| e.elements().next().is_none())
    {
        root.remove_all("dataValidations");
    }
}

/// Makes an element fit into another sheet, which can use other names for the same things.
struct Fit {
    is_same_sheet: bool,
    old: String,
    new: String,
    /// The namespaces that only the first sheet names.
    missing: Vec<(String, String)>,
}

impl Fit {
    fn between(source: &Element, target: &Element, is_same_sheet: bool) -> Self {
        let missing = source
            .attrs()
            .filter(|(name, value)| {
                name.starts_with("xmlns:") && target.attr(name).as_ref() != Some(value)
            })
            .map(|(name, value)| (name.to_owned(), value))
            .collect();
        Self {
            is_same_sheet,
            old: source.prefix().to_owned(),
            new: target.prefix().to_owned(),
            missing,
        }
    }

    fn apply(&self, item: &mut Element) {
        if self.is_same_sheet {
            return;
        }
        let mut used = HashSet::new();
        item.walk_mut(&mut |e| {
            if e.prefix() == self.old && self.old != self.new {
                e.name = format!("{}{}", self.new, e.local());
            }
            // The numbers that Excel gives to parts for its own use need not go along.
            let own: Vec<String> = e.attrs().map(|(name, _)| name.to_owned()).collect();
            for name in own {
                if name.ends_with(":uid") {
                    e.remove_attr(&name);
                } else if let Some((prefix, _)) = name.split_once(':') {
                    used.insert(prefix.to_owned());
                }
            }
            used.insert(e.prefix().trim_end_matches(':').to_owned());
        });
        for (name, value) in &self.missing {
            if used.contains(&name["xmlns:".len()..]) && item.attr(name).is_none() {
                item.set_attr(name, value);
            }
        }
    }

    fn apply_piece(&self, piece: &mut Piece) {
        match piece {
            Piece::Format(item) | Piece::Check(item) => self.apply(item),
            Piece::Extended { lists, item } => {
                // What the lists declare is missing when the other sheet has such lists already.
                for list in lists.iter_mut() {
                    for (name, value) in list.attrs() {
                        if name.starts_with("xmlns:") && item.attr(name).is_none() {
                            item.set_attr(name, &value);
                        }
                    }
                }
                lists.iter_mut().for_each(|list| self.apply(list));
                self.apply(item);
            }
        }
    }
}

impl Editor<'_> {
    pub fn move_cells(
        &mut self,
        from: &str,
        to: &str,
        sheet: &Option<String>,
    ) -> Result<String, String> {
        let (source, from) = self.place(from, sheet)?;
        // A new place without a sheet is on the same one.
        let own = Some(self.sheet_name(source).to_owned());
        let (target, to) = self.place(to, &own)?;
        self.xml(source)?;
        self.xml(target)?;
        let is_line =
            from.is_all_rows() && to.is_all_rows() || from.is_all_cols() && to.is_all_cols();
        if to.cells() > 1 && !is_line && (to.rows(), to.cols()) != (from.rows(), from.cols()) {
            return Err(format!(
                "{from} does not fit into {to}. Give only the top left cell of the new place."
            ));
        }
        let end = |start: u32, size: u32, limit: u32| {
            start.checked_add(size - 1).filter(|end| *end < limit)
        };
        let (Some(bottom), Some(right)) = (
            end(to.top, from.rows(), MAX_ROWS),
            end(to.left, from.cols(), MAX_COLS),
        ) else {
            return Err("The cells would run past the edge of the sheet.".into());
        };
        let cut = Cut {
            source,
            target,
            from,
            to: Area::new((to.top, to.left), (bottom, right)),
        };
        let done = format!(
            "Moved {} to {}.",
            self.name_of(source, from),
            self.name_of(target, cut.to)
        );
        if cut.is_same_sheet() && cut.from == cut.to {
            return Ok(done);
        }
        self.sync_tables()?;
        self.check_move(cut)?;
        self.relocate(cut)?;
        Ok(done)
    }

    /// Refuses moves that would tear something apart.
    fn check_move(&mut self, cut: Cut) -> Result<(), String> {
        let Cut {
            source,
            target,
            from,
            to,
        } = cut;
        // Whether something stands in the way at the new place, and does not leave it.
        let is_split = |area: Area| to.intersect(area).is_some() && !to.covers(area);
        let leaves = |area: Area| cut.is_same_sheet() && from.covers(area);
        for area in self.merges(source)? {
            if from.intersect(area).is_some() && !from.covers(area) {
                return Err(format!(
                    "{from} has only a part of the merged cells {area}. Move all of them, or unmerge them first."
                ));
            }
        }
        for area in self.merges(target)? {
            if is_split(area) && !leaves(area) {
                return Err(format!(
                    "The new place {to} has only a part of the merged cells {area}. Unmerge them first."
                ));
            }
        }
        for (area, (row, col)) in self.formula_areas(source)? {
            if from.intersect(area).is_none()
                || self.is_dynamic(source, (row, col))? && from.contains(row, col)
            {
                continue;
            }
            if !from.covers(area) {
                return Err(format!(
                    "The formula in {} fills {area}, and {from} has only a part of that. Move all of it.",
                    cell_name(row, col)
                ));
            }
        }
        for (area, (row, col)) in self.formula_areas(target)? {
            let goes = cut.is_same_sheet() && from.contains(row, col);
            if is_split(area) && !goes {
                return Err(format!(
                    "The formula in {} fills {area}, and a part of that would be replaced. Clear it first.",
                    cell_name(row, col)
                ));
            }
        }
        for sheet in [source, target] {
            self.check_what_if(sheet, cut)?;
        }
        let mut has_pivot = false;
        for pivot in self.pivot_places(source)?.iter() {
            let area = pivot.frame.whole();
            if !pivot.frame.touches(from) {
                continue;
            }
            if !from.covers(area) {
                return Err(format!(
                    "{from} has only a part of the pivot table \"{}\" in {area}. Move all of it.",
                    pivot.name
                ));
            }
            if !cut.is_same_sheet() && self.has_slicer(&pivot.name)? {
                return Err(format!(
                    "The pivot table \"{}\" has a slicer or timeline, so it can only go to another sheet in Excel.",
                    pivot.name
                ));
            }
            has_pivot = true;
        }
        for pivot in self.pivot_places(target)?.iter() {
            let area = pivot.frame.whole();
            if pivot.frame.touches(to) && !leaves(area) {
                return Err(format!(
                    "The pivot table \"{}\" in {area} is in the way. Choose another place.",
                    pivot.name
                ));
            }
        }
        let mut has_table = false;
        for table in self.tables(source)? {
            let area = table.area;
            if from.covers(area) {
                has_table = true;
                continue;
            }
            let data = Area {
                top: area.top + table.header_rows,
                bottom: area.bottom - table.totals_rows,
                ..area
            };
            let Some(part) = from.intersect(area) else {
                continue;
            };
            if !data.covers(part) {
                return Err(format!(
                    "{from} has only a part of table \"{}\" in {area} with its header or totals. Move the whole table, or only cells between them.",
                    table.name
                ));
            }
        }
        let merges = self.merges(source)?;
        let has_merge = merges.into_iter().any(|m| from.covers(m));
        for table in self.tables(target)? {
            if to.intersect(table.area).is_none() || leaves(table.area) {
                continue;
            }
            if to.covers(table.area) || has_table || has_merge || has_pivot {
                return Err(format!(
                    "Table \"{}\" in {} is in the way. Choose another place.",
                    table.name, table.area
                ));
            }
        }
        if !cut.is_same_sheet()
            && let Some(note) = self.note_in(source, from)?
        {
            return Err(format!(
                "{note} has a note or comment, which cannot go to another sheet. Move the cells on their own sheet, or copy them."
            ));
        }
        Ok(())
    }

    /// Whether a formula fills as many cells as its result needs.
    fn is_dynamic(&self, sheet: usize, (row, col): (u32, u32)) -> Result<bool, String> {
        let cell = self.xml(sheet)?.cell(row, col);
        Ok(cell.is_some_and(|c| c.attr("cm").is_some()))
    }

    /// What-if tables name the cells they try values in.
    fn check_what_if(&mut self, sheet: usize, cut: Cut) -> Result<(), String> {
        for (area, (row, col)) in self.formula_areas(sheet)? {
            let cell = self.xml(sheet)?.cell(row, col);
            let Some(f) = cell.and_then(|e| e.child("f").cloned()) else {
                continue;
            };
            if f.attr("t").as_deref() != Some("dataTable") {
                continue;
            }
            let inputs = ["r1", "r2"].iter().filter_map(|n| Area::parse(&f.attr(n)?));
            let places = || inputs.clone().chain([area]);
            let is_near = sheet == cut.source && places().any(|a| a.intersect(cut.from).is_some())
                || sheet == cut.target && places().any(|a| a.intersect(cut.to).is_some());
            if is_near {
                return Err(format!(
                    "The what-if table in {area} uses these cells, so they cannot be moved here."
                ));
            }
        }
        Ok(())
    }

    /// The first cell of an area that has a note or a comment.
    fn note_in(&mut self, sheet: usize, area: Area) -> Result<Option<String>, String> {
        let part = self.file.sheets[sheet].part.clone();
        for link in self.file.package.relationships(&part)? {
            let is_list = matches!(link.kind.as_str(), "comments" | "threadedComment");
            if !is_list || link.external || !self.file.package.contains(&link.target) {
                continue;
            }
            let mut found = None;
            self.document(&link.target)?.root.walk(&mut |e| {
                let at = e.attr("ref").and_then(|r| Area::parse(&r));
                if let Some(at) = at.filter(|a| area.covers(*a)) {
                    found.get_or_insert(at);
                }
            });
            if let Some(at) = found {
                return Ok(Some(self.name_of(sheet, at)));
            }
        }
        Ok(None)
    }

    fn relocate(&mut self, cut: Cut) -> Result<(), String> {
        let names = [cut.source, cut.target].map(|s| self.sheet_name(s).to_owned());
        self.expand_users(cut.source)?;
        if !cut.is_same_sheet() {
            self.expand_users(cut.target)?;
        }
        let list = self.file.workbook.root.child("definedNames");
        let local_names: Vec<String> = list
            .into_iter()
            .flat_map(Element::elements)
            .filter(|n| n.index("localSheetId") == Some(cut.source))
            .filter_map(|n| n.attr("name"))
            .collect();
        let relocation = Relocation {
            from_sheet: &names[0],
            to_sheet: &names[1],
            from: cut.from,
            to: cut.to,
            local_names: &local_names,
        };
        // Rules cover many cells with one formula, so they are followed on their own.
        let mut rules = Vec::new();
        let mut pieces = Vec::new();
        for sheet in 0..self.file.sheets.len() {
            let Some(xml) = &self.file.sheets[sheet].xml else {
                rules.push(None);
                continue;
            };
            let name = self.sheet_name(sheet);
            let follow = |formula: &str, moves: bool, spread: (u32, u32)| {
                let reader = Reader {
                    sheet: Some(name),
                    moves,
                    spread,
                };
                relocation.follow(formula, reader)
            };
            let splitter = Splitter {
                cut,
                sheet,
                follow: &follow,
            };
            let mut root = xml.doc.root.clone();
            pieces.extend(splitter.split_sheet(&mut root));
            rules.push(Some(root));
        }
        let texts = self.name_texts();
        self.release_spills(cut)?;
        let taken = self.take_cells(cut)?;
        let sheet_names: Vec<String> = self.file.sheets.iter().map(|s| s.name.clone()).collect();
        self.rewrite_formulas(
            |own, formula| {
                let reader = Reader {
                    sheet: own.map(|i| sheet_names[i].as_str()),
                    ..Reader::default()
                };
                relocation.follow(formula, reader)
            },
            true,
        )?;
        self.keep_names(&texts, cut);
        self.store_split_rules(cut, rules, pieces)?;
        self.put_cells(cut, taken, |formula| {
            let reader = Reader {
                sheet: Some(&names[0]),
                moves: true,
                spread: (0, 0),
            };
            relocation.follow(formula, reader)
        })?;
        self.move_frame(cut)?;
        self.move_links(cut)?;
        self.move_tables(cut)?;
        self.move_pivots(cut)?;
        if cut.is_same_sheet() {
            self.move_parts(cut)?;
        }
        self.rewrite_pivots(&names[0], |source| {
            let area = source.attr("ref").and_then(|r| Area::parse(&r));
            if let Some(area) = area.filter(|a| cut.from.covers(*a)) {
                source.set_attr("ref", &cut.moved(area).to_string());
                source.set_attr("sheet", &names[1]);
            }
        })?;
        let typed = std::mem::take(&mut self.typed);
        self.typed = typed
            .into_iter()
            .filter_map(|(sheet, row, col)| {
                if sheet == cut.source && cut.from.contains(row, col) {
                    let area = cut.moved(Area::cell(row, col));
                    return Some((cut.target, area.top, area.left));
                }
                let is_replaced = sheet == cut.target && cut.to.contains(row, col);
                (!is_replaced).then_some((sheet, row, col))
            })
            .collect();
        self.forget();
        self.touch(cut.source, cut.from);
        self.touch(cut.target, cut.to);
        Ok(())
    }

    fn name_texts(&self) -> Vec<(Option<String>, String)> {
        let list = self.file.workbook.root.child("definedNames");
        let names = list.into_iter().flat_map(Element::elements);
        names.map(|n| (n.attr("name"), n.text())).collect()
    }

    /// Names that count from the cell they are used in do not follow cells, and neither do print
    /// areas and filters to another sheet.
    fn keep_names(&mut self, texts: &[(Option<String>, String)], cut: Cut) {
        let list = self.file.workbook.root.child_mut("definedNames");
        let names = list.into_iter().flat_map(Element::elements_mut);
        for (entry, (name, old)) in names.zip(texts) {
            let new = entry.text();
            let is_own = name.as_ref().is_some_and(|n| n.starts_with("_xlnm."));
            let is_wrong = has_relative(old)
                || is_own
                    && (!cut.is_same_sheet() || new.contains("#REF!") && !old.contains("#REF!"));
            if new != *old && is_wrong {
                entry.set_text(old);
            }
        }
    }

    /// Takes away the results that moving formulas put into other cells. They are filled again.
    fn release_spills(&mut self, cut: Cut) -> Result<(), String> {
        for (area, (row, col)) in self.formula_areas(cut.source)? {
            if area.cells() == 1
                || !cut.from.contains(row, col)
                || !self.is_dynamic(cut.source, (row, col))?
            {
                continue;
            }
            let cells = self.stored_cells(cut.source, area)?;
            let xml = self.xml_mut(cut.source)?;
            for (r, c) in cells {
                let Some(mut e) = xml.cell(r, c) else {
                    continue;
                };
                if (r, c) == (row, col) {
                    if let Some(f) = e.child_mut("f") {
                        f.set_attr("ref", &cell_name(r, c));
                    }
                } else {
                    e.children.clear();
                    e.remove_attr("t");
                }
                xml.set_cell(r, c, e);
            }
            self.touch(cut.source, area);
        }
        Ok(())
    }

    /// The part of a cut that has to be looked at cell by cell.
    fn filled(&self, cut: Cut) -> Result<Area, String> {
        let mut area = cut.from;
        let used = |sheet: usize| self.used_area(sheet).map(Option::unwrap_or_default);
        let (a, b) = (used(cut.source)?, used(cut.target)?);
        if area.is_all_rows() {
            area.bottom = a.bottom.max(b.bottom);
        }
        if area.is_all_cols() {
            area.right = a.right.max(b.right);
        }
        self.limited(area)?;
        Ok(area)
    }

    /// Empties the cells that move and those they replace, and returns what goes along.
    fn take_cells(&mut self, cut: Cut) -> Result<Taken, String> {
        let from = self.filled(cut)?;
        let mut cells = Taken::new();
        for (row, col) in self.moving_cells(cut, cut.source, from)? {
            let e = self.xml(cut.source)?.cell(row, col);
            let style = self.style_of(cut.source, row, col)?;
            if e.is_some() || style != 0 {
                cells.insert((row, col), (e, style));
            }
        }
        let to = Area {
            bottom: cut.to.top + (from.bottom - from.top),
            right: cut.to.left + (from.right - from.left),
            ..cut.to
        };
        for (sheet, area) in [(cut.source, from), (cut.target, to)] {
            for (row, col) in self.stored_cells(sheet, area)? {
                self.xml_mut(sheet)?.remove_cell(row, col);
            }
            if cut.from.is_all_rows() || cut.from.is_all_cols() {
                continue;
            }
            for (row, col) in self.moving_cells(cut, sheet, area)? {
                if self.style_of(sheet, row, col)? != 0 {
                    // The look of the whole row or column would show.
                    self.set_style(sheet, row, col, 0)?;
                }
            }
        }
        Ok(cells)
    }

    /// Every cell, whose look can come from its row or column. Whole rows and columns bring that
    /// along themselves.
    fn moving_cells(&self, cut: Cut, sheet: usize, area: Area) -> Result<Vec<(u32, u32)>, String> {
        if cut.from.is_all_rows() || cut.from.is_all_cols() {
            return self.stored_cells(sheet, area);
        }
        let rows = area.top..=area.bottom;
        Ok(rows
            .flat_map(|row| (area.left..=area.right).map(move |col| (row, col)))
            .collect())
    }

    fn put_cells(
        &mut self,
        cut: Cut,
        taken: Taken,
        follow: impl Fn(&str) -> String,
    ) -> Result<(), String> {
        let fit = Fit::between(
            &self.xml(cut.source)?.doc.root,
            &self.xml(cut.target)?.doc.root,
            cut.is_same_sheet(),
        );
        let xml = self.xml_mut(cut.target)?;
        let prefix = xml.prefix().to_owned();
        for ((row, col), (e, style)) in taken {
            let mut e = e.unwrap_or_else(|| element(&prefix, "c"));
            fit.apply(&mut e);
            if let Some(f) = e.child_mut("f") {
                let old = f.text();
                let new = follow(&old);
                if new != old {
                    f.set_text(&new);
                }
                cut.move_refs(f);
            }
            if style == 0 {
                e.remove_attr("s");
            } else {
                e.set_attr("s", &style.to_string());
            }
            let to = cut.moved(Area::cell(row, col));
            xml.set_cell(to.top, to.left, e);
        }
        Ok(())
    }

    fn store_split_rules(
        &mut self,
        cut: Cut,
        rules: Vec<Option<Element>>,
        mut pieces: Vec<Piece>,
    ) -> Result<(), String> {
        const LISTS: &[&str] = &["conditionalFormatting", "dataValidations", "extLst"];
        if !cut.is_same_sheet() {
            let fit = Fit::between(
                &self.xml(cut.source)?.doc.root,
                &self.xml(cut.target)?.doc.root,
                cut.is_same_sheet(),
            );
            pieces.iter_mut().for_each(|p| fit.apply_piece(p));
        }
        for (sheet, new) in rules.into_iter().enumerate() {
            let Some(mut new) = new else { continue };
            if sheet == cut.target {
                pieces.drain(..).for_each(|p| put_piece(&mut new, p));
            }
            let lists = |root: &Element| -> Vec<Element> {
                let lists = root.elements().filter(|e| LISTS.contains(&e.local()));
                lists.cloned().collect()
            };
            let text =
                |lists: &[Element]| -> String { lists.iter().map(Element::to_xml).collect() };
            let old = lists(&self.xml(sheet)?.doc.root);
            if text(&old) == text(&lists(&new)) {
                continue;
            }
            update_counts(&mut new);
            let root = &mut self.xml_mut(sheet)?.doc.root;
            root.retain_elements(|e| !LISTS.contains(&e.local()));
            for list in lists(&new) {
                root.insert_ordered(list, ORDER);
            }
        }
        Ok(())
    }

    /// Merged cells, the filter, and the size and look of whole rows and columns.
    fn move_frame(&mut self, cut: Cut) -> Result<(), String> {
        let old = self.merges(cut.source)?;
        let going: Vec<Area> = old.into_iter().filter(|m| cut.from.covers(*m)).collect();
        for (sheet, area) in [(cut.source, cut.from), (cut.target, cut.to)] {
            let is_gone = |m: &Area| area.covers(*m);
            if !self.merges(sheet)?.iter().any(is_gone) {
                continue;
            }
            let root = &mut self.xml_mut(sheet)?.doc.root;
            if let Some(list) = root.child_mut("mergeCells") {
                list.retain_elements(|m| {
                    let own = m.attr("ref").and_then(|r| Area::parse(&r));
                    own.is_none_or(|a| !area.covers(a))
                });
                let count = list.elements().count();
                list.set_attr("count", &count.to_string());
                if count == 0 {
                    root.remove_all("mergeCells");
                }
            }
        }
        for merge in going {
            self.add_merge(cut.target, cut.moved(merge))?;
        }
        if cut.is_same_sheet() {
            let root = &mut self.xml_mut(cut.source)?.doc.root;
            for name in ["autoFilter", "sortState"] {
                if let Some(e) = root.child_mut(name) {
                    cut.move_refs(e);
                }
            }
        }
        if cut.from.is_all_rows() {
            self.move_columns(cut)?;
        }
        if cut.from.is_all_cols() {
            self.move_rows(cut)?;
        }
        Ok(())
    }

    fn move_columns(&mut self, cut: Cut) -> Result<(), String> {
        let entries = |root: &Element| -> Vec<(u32, u32, Element)> {
            let cols = root.child("cols").into_iter().flat_map(Element::elements);
            cols.filter_map(|c| {
                let first = c.index("min")?.checked_sub(1)?;
                let last = c.index("max")?.checked_sub(1)?;
                Some((first as u32, last as u32, c.clone()))
            })
            .collect()
        };
        let moved: Vec<(u32, u32, Element)> = entries(&self.xml(cut.source)?.doc.root)
            .into_iter()
            .filter_map(|(first, last, e)| {
                let (first, last) = (first.max(cut.from.left), last.min(cut.from.right));
                let by = |col: u32| col - cut.from.left + cut.to.left;
                (first <= last).then(|| (by(first), by(last), e))
            })
            .collect();
        for (sheet, area) in [(cut.source, cut.from), (cut.target, cut.to)] {
            let old = entries(&self.xml(sheet)?.doc.root);
            let mut new: Vec<(u32, u32, Element)> = Vec::new();
            for (first, last, e) in old {
                if first < area.left {
                    new.push((first, last.min(area.left - 1), e.clone()));
                }
                if last > area.right {
                    new.push((first.max(area.right + 1), last, e));
                }
            }
            if sheet == cut.target && area == cut.to {
                new.extend(moved.iter().cloned());
            }
            new.sort_by_key(|entry| entry.0);
            let xml = self.xml_mut(sheet)?;
            let prefix = xml.prefix().to_owned();
            let root = &mut xml.doc.root;
            if new.is_empty() {
                root.remove_all("cols");
                continue;
            }
            let list = root.ensure_ordered("cols", ORDER);
            list.children.clear();
            for (first, last, mut e) in new {
                e.name = format!("{prefix}col");
                e.set_attr("min", &(first + 1).to_string());
                e.set_attr("max", &(last + 1).to_string());
                list.push(e);
            }
        }
        Ok(())
    }

    fn move_rows(&mut self, cut: Cut) -> Result<(), String> {
        let mut rows = Vec::new();
        for (sheet, area) in [(cut.source, cut.from), (cut.target, cut.to)] {
            let xml = self.xml_mut(sheet)?;
            let plain = element(xml.prefix(), "row");
            for (&row, data) in xml.rows.range_mut(area.top..=area.bottom) {
                let old = std::mem::replace(&mut data.element, plain.clone());
                if sheet == cut.source && area == cut.from {
                    rows.push((row - cut.from.top + cut.to.top, old));
                }
            }
        }
        let xml = self.xml_mut(cut.target)?;
        let name = format!("{}row", xml.prefix());
        for (row, mut e) in rows {
            e.name.clone_from(&name);
            for extra in ["spans", "r"] {
                e.remove_attr(extra);
            }
            xml.row_mut(row).element = e;
        }
        Ok(())
    }

    fn move_links(&mut self, cut: Cut) -> Result<(), String> {
        let area_of = |e: &Element| e.attr("ref").and_then(|r| Area::parse(&r));
        let mut going = Vec::new();
        for (sheet, area) in [(cut.source, cut.from), (cut.target, cut.to)] {
            let list = self.xml(sheet)?.doc.root.child("hyperlinks");
            let is_gone = |e: &Element| area_of(e).is_some_and(|a| area.covers(a));
            if !list.is_some_and(|l| l.elements().any(is_gone)) {
                continue;
            }
            let root = &mut self.xml_mut(sheet)?.doc.root;
            let Some(list) = root.child_mut("hyperlinks") else {
                continue;
            };
            if sheet == cut.source && area == cut.from {
                going.extend(list.elements().filter(|e| is_gone(e)).cloned());
            }
            list.retain_elements(|e| !is_gone(e));
            if list.elements().next().is_none() {
                root.remove_all("hyperlinks");
            }
        }
        if going.is_empty() {
            return Ok(());
        }
        let owners = [cut.source, cut.target].map(|s| self.file.sheets[s].part.clone());
        let links = self.file.package.relationships(&owners[0])?;
        let fit = Fit::between(
            &self.xml(cut.source)?.doc.root,
            &self.xml(cut.target)?.doc.root,
            cut.is_same_sheet(),
        );
        for mut item in going {
            let target = item
                .rel_id("id")
                .and_then(|id| links.iter().find(|l| l.id == id));
            if let Some(link) = target.filter(|_| !cut.is_same_sheet()) {
                let old = item.attrs().find(|(_, value)| *value == link.id);
                let old = old.map(|(name, _)| name.to_owned());
                item.remove_attr(&old.unwrap_or_default());
                let package = &mut self.file.package;
                let id = if link.external {
                    package.add_external_link(&owners[1], "hyperlink", &link.target)?
                } else {
                    package.add_relationship(&owners[1], "hyperlink", &link.target)?
                };
                package.remove_relationship(&owners[0], &link.id)?;
                let attr = self.link_attribute(cut.target)?;
                item.set_attr(&attr, &id);
            }
            fit.apply(&mut item);
            cut.move_refs(&mut item);
            let root = &mut self.xml_mut(cut.target)?.doc.root;
            root.ensure_ordered("hyperlinks", ORDER).push(item);
        }
        Ok(())
    }

    fn move_tables(&mut self, cut: Cut) -> Result<(), String> {
        let tables = self.tables(cut.source)?;
        let going: Vec<String> = tables
            .into_iter()
            .filter(|t| cut.from.covers(t.area))
            .map(|t| t.part)
            .collect();
        let owners = [cut.source, cut.target].map(|s| self.file.sheets[s].part.clone());
        for part in going {
            self.shift_document(&part, |root| cut.move_refs(root))?;
            if cut.is_same_sheet() {
                continue;
            }
            let links = self.file.package.relationships(&owners[0])?;
            if let Some(link) = links.iter().find(|l| l.target == part) {
                self.unlink_table(cut.source, &link.id)?;
            }
            let id = self
                .file
                .package
                .add_relationship(&owners[1], "table", &part)?;
            let attr = self.link_attribute(cut.target)?;
            let xml = self.xml_mut(cut.target)?;
            let entry = element(xml.prefix(), "tablePart").with(&attr, id);
            let list = xml.doc.root.ensure_ordered("tableParts", ORDER);
            list.push(entry);
            let count = list.elements().count();
            list.set_attr("count", &count.to_string());
        }
        Ok(())
    }

    fn move_pivots(&mut self, cut: Cut) -> Result<(), String> {
        let owners = [cut.source, cut.target].map(|s| self.file.sheets[s].part.clone());
        for pivot in self.pivot_places(cut.source)?.iter() {
            if !cut.from.covers(pivot.frame.whole()) {
                continue;
            }
            self.shift_document(&pivot.part, |root| {
                root.child_mut("location")
                    .into_iter()
                    .for_each(|l| cut.move_refs(l));
            })?;
            if cut.is_same_sheet() {
                continue;
            }
            let package = &mut self.file.package;
            for link in package.relationships(&owners[0])? {
                if link.target == pivot.part {
                    package.remove_relationship(&owners[0], &link.id)?;
                }
            }
            package.add_relationship(&owners[1], "pivotTable", &pivot.part)?;
        }
        Ok(())
    }

    /// Notes, comments, and what is drawn on the cells.
    fn move_parts(&mut self, cut: Cut) -> Result<(), String> {
        let follow = |list: &mut Element| {
            for item in list.elements_mut() {
                let Some(at) = item.attr("ref").and_then(|r| Area::parse(&r)) else {
                    continue;
                };
                match cut.place(at.top, at.left) {
                    Some((row, col)) => item.set_attr("ref", &cell_name(row, col)),
                    None => item.name.clear(),
                }
            }
            list.retain_elements(|e| !e.name.is_empty());
        };
        let part = self.file.sheets[cut.source].part.clone();
        for link in self.file.package.relationships(&part)? {
            if link.external || !self.file.package.contains(&link.target) {
                continue;
            }
            match link.kind.as_str() {
                "comments" => self.shift_document(&link.target, |root| {
                    root.child_mut("commentList").into_iter().for_each(follow);
                })?,
                "threadedComment" => self.shift_document(&link.target, follow)?,
                "vmlDrawing" => self.shift_document(&link.target, |root| {
                    move_notes(root, |row, col| cut.place(row, col));
                })?,
                "drawing" => self.shift_document(&link.target, |root| {
                    root.elements_mut().for_each(|a| move_anchor(a, cut));
                })?,
                _ => {}
            }
        }
        Ok(())
    }
}

type Taken = BTreeMap<(u32, u32), (Option<Element>, u32)>;

/// Moves a picture or chart that lies on the cells that move.
fn move_anchor(anchor: &mut Element, cut: Cut) {
    let is_fixed = anchor.attr("editAs").as_deref() == Some("absolute");
    if is_fixed || !matches!(anchor.local(), "oneCellAnchor" | "twoCellAnchor") {
        return;
    }
    let corner = |anchor: &Element, name: &str| -> Option<(u32, u32)> {
        let read = |index: &str| -> Option<u32> {
            anchor.path(&[name, index])?.text().trim().parse().ok()
        };
        Some((read("row")?, read("col")?))
    };
    let Some(first) = corner(anchor, "from") else {
        return;
    };
    // The end can touch the next cell without covering any of it.
    let last = corner(anchor, "to").unwrap_or(first);
    let is_inside = cut.from.contains(first.0, first.1)
        && last.0 <= cut.from.bottom.saturating_add(1)
        && last.1 <= cut.from.right.saturating_add(1);
    if !is_inside {
        return;
    }
    let by = |to: u32, from: u32| i64::from(to) - i64::from(from);
    for name in ["from", "to"] {
        let Some((row, col)) = corner(anchor, name) else {
            continue;
        };
        let Some(corner) = anchor.child_mut(name) else {
            continue;
        };
        for (index, old, by) in [
            ("row", row, by(cut.to.top, cut.from.top)),
            ("col", col, by(cut.to.left, cut.from.left)),
        ] {
            if let Some(e) = corner.child_mut(index) {
                e.set_text(&(i64::from(old) + by).max(0).to_string());
            }
        }
    }
}
