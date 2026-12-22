//! What a range does: select, copy, clear, insert, delete, fill, and merge.

use serde_json::{Value as Json, json};

use super::super::book::Written;
use super::super::convert::{Mixed, Operator, calculate, to_long};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::{By, Range, Thing, from_model, no_member, object};
use crate::sheets::formula::rewrite::{Shift, copy_shift};
use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS, Sheet};

const PASTE_ALL: i32 = -4104;
const PASTE_VALUES: i32 = -4163;
const PASTE_FORMATS: i32 = -4122;
const PASTE_FORMULAS: i32 = -4123;
const PASTE_WIDTHS: i32 = 8;
/// Cells that are turned from rows into columns one by one.
const MAX_TURNED: u64 = 5_000;
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

impl Machine<'_> {
    pub(super) fn range_do(&mut self, range: &Range, name: &str, args: &Args) -> Res {
        let id = range.sheet;
        match name {
            "select" | "activate" => {
                args.all();
                if id != self.excel.active {
                    return Err(Fault::excel("Select the sheet before its cells."));
                }
                if name == "activate"
                    && let Some(old) = self.excel.selections.get(&id)
                    && let (Ok(old), Ok(new)) = (old.first(), range.first())
                    && old.covers(new)
                    && (old.top, old.left) == (new.top, new.left)
                {
                    // The cell is already the active one of a larger selection.
                    return Ok(Value::Bool(true));
                }
                self.select(range)
            }
            "copy" | "cut" => {
                let [target] = args.bind(["destination"])?;
                let is_cut = name == "cut";
                if target.is_missing() {
                    self.excel.clipboard = Some((range.clone(), is_cut));
                    return Ok(Value::Bool(true));
                }
                let target = self.range_argument(&target)?;
                if is_cut {
                    self.move_cells(range, &target)?;
                } else {
                    self.copy_cells(range, &target, "all")?;
                }
                Ok(Value::Bool(true))
            }
            "pastespecial" => self.paste_special(range, args),
            "clear" => self.clear(range, "all"),
            "clearformats" => self.clear(range, "formats"),
            "clearcontents" => {
                for area in range.all()? {
                    self.clear_contents(id, area)?;
                }
                Ok(Value::Bool(true))
            }
            "clearhyperlinks" => self.links_get(id, Some(range), "delete", args),
            "clearcomments" | "clearnotes" | "addcomment" | "addcommentthreaded" => {
                Err(Fault::with(438, "Macros cannot change comments here."))
            }
            "insert" => self.insert(range, args),
            "delete" => self.delete(range, args),
            "autofill" => self.auto_fill(range, args),
            "filldown" | "fillup" | "fillright" | "fillleft" => self.fill(range, name),
            "sort" => self.range_sort(range, args),
            "autofilter" => self.range_filter(range, args),
            "removeduplicates" => self.remove_duplicates(range, args),
            "find" | "findnext" | "findprevious" => self.find(range, name, args),
            "replace" => self.replace(range, args),
            "specialcells" => self.special_cells(range, args),
            "texttocolumns" => self.text_to_columns(range, args),
            "advancedfilter" => self.advanced_filter(range, args),
            "subtotal" => self.subtotal(range, args),
            "removesubtotal" => self.remove_subtotal(range),
            "consolidate" => self.consolidate(range, args),
            "goalseek" => self.goal_seek(range, args),
            "dataseries" => self.data_series(range, args),
            "merge" => {
                let [across] = args.bind(["across"])?;
                let across = self.truth(&across, false)?;
                for area in range.all()? {
                    // Only the first cell with something in it stays.
                    let step = if across { 1 } else { area.rows() };
                    for top in (area.top..=area.bottom).step_by(step as usize) {
                        let bottom = top + step - 1;
                        self.keep_first(
                            id,
                            Area {
                                top,
                                bottom,
                                ..area
                            },
                        )?;
                    }
                    let name = self.excel.book.name(id, area)?;
                    self.excel
                        .book
                        .apply(json!({"op": "merge", "range": name, "across": across}))?;
                }
                Ok(Value::Empty)
            }
            "unmerge" => {
                for area in range.all()? {
                    // Merged cells that only touch the range are taken apart as well.
                    let merges = &self.excel.book.sheet(id)?.merges;
                    let touched = merges.iter().filter(|m| m.intersect(area).is_some());
                    if let Some(all) = touched.copied().reduce(Area::union) {
                        let name = self.excel.book.name(id, all.union(area))?;
                        self.excel
                            .book
                            .apply(json!({"op": "unmerge", "range": name}))?;
                    }
                }
                Ok(Value::Empty)
            }
            "autofit" => {
                for area in range.all()? {
                    let is_rows =
                        range.by == By::Rows || area.is_all_cols() && range.by != By::Columns;
                    let op = if is_rows {
                        let lines = Area {
                            left: 0,
                            right: MAX_COLS - 1,
                            ..area
                        };
                        json!({"op": "rows", "rows": self.excel.book.name(id, lines)?, "height": "auto"})
                    } else {
                        let lines = Area {
                            top: 0,
                            bottom: MAX_ROWS - 1,
                            ..area
                        };
                        json!({"op": "columns", "columns": self.excel.book.name(id, lines)?, "width": "auto"})
                    };
                    self.excel.book.apply(op)?;
                }
                Ok(Value::Bool(true))
            }
            "borderaround" => {
                let [style, weight, index, color, _] =
                    args.bind(["linestyle", "weight", "colorindex", "color", "themecolor"])?;
                for side in 7..=10 {
                    let border = Thing::Borders(range.clone(), Some(side));
                    let given = [
                        ("linestyle", &style),
                        ("weight", &weight),
                        ("colorindex", &index),
                        ("color", &color),
                    ];
                    self.excel_put(&border, "linestyle", &Args::default(), Value::Long(1))?;
                    for (name, value) in given.into_iter().filter(|g| !g.1.is_missing()) {
                        self.excel_put(&border, name, &Args::default(), value.clone())?;
                    }
                }
                Ok(Value::Bool(true))
            }
            "calculate" => {
                self.excel.book.calculate();
                Ok(Value::Empty)
            }
            "show" | "dirty" => Ok(Value::Empty),
            "group" if self.group_pivot(range, Some(args))? => Ok(Value::Bool(true)),
            "ungroup" if self.group_pivot(range, None)? => Ok(Value::Bool(true)),
            "group" | "ungroup" | "autooutline" | "clearoutline" => self.outline_do(range, name, args),
            "printout" | "printpreview" => self.refuse("print (Range.PrintOut)"),
            "exportasfixedformat" => self.refuse("write other files (Range.ExportAsFixedFormat)"),
            "speak" => self.refuse("speak (Range.Speak)"),
            _ => no_member(),
        }
    }

    pub(super) fn range_argument(&mut self, value: &Value) -> Res<Range> {
        match value {
            Value::Object(o) => match o.as_excel() {
                Some(Thing::Range(range)) => Ok(range.clone()),
                _ => Err(Fault::new(13)),
            },
            _ => Err(Fault::with(424, "A range is needed here.")),
        }
    }

    pub(super) fn select(&mut self, range: &Range) -> Res {
        range.first()?;
        self.excel.active = range.sheet;
        self.excel.selections.insert(range.sheet, range.clone());
        Ok(Value::Bool(true))
    }

    /// Where copied cells go: the whole target when they fit into it several times, or else as
    /// many cells as there are.
    fn target_of(source: Area, target: Area) -> Res<Area> {
        let fits = target.rows().is_multiple_of(source.rows())
            && target.cols().is_multiple_of(source.cols());
        // Whole rows and columns of cells that are not are only their start.
        let is_whole = (target.is_all_rows() && !source.is_all_rows())
            || (target.is_all_cols() && !source.is_all_cols());
        if fits && !is_whole {
            return Ok(target);
        }
        let (bottom, right) = (
            target.top + (source.rows() - 1),
            target.left + (source.cols() - 1),
        );
        if bottom >= MAX_ROWS || right >= MAX_COLS {
            return Err(Fault::excel("The copied cells do not fit there."));
        }
        Ok(Area {
            bottom,
            right,
            ..target
        })
    }

    /// The areas that are copied. Rows that a filter hides stay out.
    fn copied(&mut self, range: &Range) -> Res<Vec<Area>> {
        let areas = range.all()?;
        if !self.is_filter_on(range.sheet)? {
            return Ok(areas);
        }
        Ok(visible_rows(self.excel.book.sheet(range.sheet)?, &areas))
    }

    /// Copies areas that share their rows or their columns so that they end up next to each other.
    pub(super) fn copy_cells(&mut self, from: &Range, to: &Range, what: &str) -> Res<()> {
        let areas = self.copied(from)?;
        let mut places = Vec::new();
        for target in to.all()? {
            if let [source] = areas[..] {
                places.push((source, Self::target_of(source, target)?));
                continue;
            }
            let (mut row, mut col) = (target.top, target.left);
            let is_stacked = areas
                .windows(2)
                .all(|w| (w[0].left, w[0].right) == (w[1].left, w[1].right));
            let is_beside = areas
                .windows(2)
                .all(|w| (w[0].top, w[0].bottom) == (w[1].top, w[1].bottom));
            if !is_stacked && !is_beside {
                return Err(Fault::excel(
                    "Areas can only be copied together when they have the same rows or columns.",
                ));
            }
            for source in &areas {
                let place = Self::target_of(*source, Area::cell(row, col))?;
                places.push((*source, place));
                if is_stacked {
                    row = place.bottom + 1;
                } else {
                    col = place.right + 1;
                }
            }
        }
        for (source, target) in places {
            self.charge_steps(target.cells().min(200_000) as usize / 4)?;
            self.excel
                .book
                .copy((from.sheet, source), (to.sheet, target), what)?;
            if what == "all" && source.is_all_rows() {
                self.copy_widths(from.sheet, source, to.sheet, target.left)?;
            }
        }
        Ok(())
    }

    fn copy_widths(&mut self, from: u32, source: Area, to: u32, left: u32) -> Res<()> {
        for col in source.left..=source.right {
            let span = self.excel.book.sheet(from)?.column(col);
            let width = span.and_then(|c| c.width);
            let place = left + (col - source.left);
            if let Some(width) = width.filter(|_| place < MAX_COLS) {
                self.excel
                    .book
                    .columns(to, place, place, Some(width), None)?;
            }
        }
        Ok(())
    }

    fn move_cells(&mut self, from: &Range, to: &Range) -> Res<()> {
        let [source] = from.all()?[..] else {
            return Err(Fault::excel("Only one area can be cut at a time."));
        };
        let target = Self::target_of(source, Area::cell(to.first()?.top, to.first()?.left))?;
        if (from.sheet, source) == (to.sheet, target) {
            return Ok(());
        }
        let op = json!({
            "op": "move",
            "from": self.excel.book.name(from.sheet, source)?,
            "to": self.excel.book.name(to.sheet, Area::cell(target.top, target.left))?,
        });
        self.excel.book.apply(op)
    }

    /// Puts the copied cells into a range.
    pub(super) fn paste(&mut self, target: &Range) -> Res<()> {
        let Some((source, is_cut)) = self.excel.clipboard.clone() else {
            return Err(Fault::excel(
                "There are no copied cells to paste. Macros cannot use the clipboard.",
            ));
        };
        if is_cut {
            self.excel.clipboard = None;
            return self.move_cells(&source, target);
        }
        self.copy_cells(&source, target, "all")
    }

    fn paste_special(&mut self, target: &Range, args: &Args) -> Res {
        let [what, operation, skips, turns] =
            args.bind(["paste", "operation", "skipblanks", "transpose"])?;
        let what = self.long(&what, PASTE_ALL)?;
        let operation = self.long(&operation, -4142)?;
        let (skips, turns) = (self.truth(&skips, false)?, self.truth(&turns, false)?);
        let Some((source, _)) = self.excel.clipboard.clone() else {
            return Err(Fault::excel(
                "There are no copied cells to paste. Macros cannot use the clipboard.",
            ));
        };
        let is_plain = operation == -4142 && !skips && !turns;
        match what {
            PASTE_WIDTHS => {
                let area = source.first()?;
                self.copy_widths(source.sheet, area, target.sheet, target.first()?.left)?;
            }
            PASTE_ALL | 7 | 13 | 14 if is_plain => self.copy_cells(&source, target, "all")?,
            PASTE_FORMATS if !turns => self.copy_cells(&source, target, "formats")?,
            PASTE_FORMULAS if is_plain => self.copy_cells(&source, target, "contents")?,
            PASTE_VALUES if is_plain => {
                self.paste_values(&source, target, operation, skips, false, false)?
            }
            11 | 12 if !turns && operation == -4142 => {
                if what == 11 {
                    self.copy_cells(&source, target, "contents")?;
                } else {
                    self.paste_values(&source, target, operation, skips, false, false)?;
                }
                self.paste_number_formats(&source, target)?;
            }
            PASTE_ALL | PASTE_VALUES | PASTE_FORMULAS | PASTE_FORMATS | 11 | 12 => {
                if turns && what != PASTE_VALUES && what != 12 {
                    self.turn_looks(&source, target)?;
                }
                if what != PASTE_FORMATS {
                    let keeps_formulas = !matches!(what, PASTE_VALUES | 12);
                    self.paste_values(&source, target, operation, skips, turns, keeps_formulas)?;
                }
            }
            -4144 => return Err(Fault::with(438, "Macros cannot change comments here.")),
            6 => {
                return Err(Fault::with(
                    438,
                    "Validation cannot be pasted here. Set it with Range.Validation.",
                ));
            }
            _ => return Err(Fault::new(1004)),
        }
        // The pasted cells are selected, as after pasting by hand.
        if target.sheet == self.excel.active {
            self.select(target)?;
        }
        Ok(Value::Bool(true))
    }

    /// Gives cells the looks of other cells whose rows are its columns.
    fn turn_looks(&mut self, source: &Range, target: &Range) -> Res<()> {
        let (area, first) = (source.first()?, target.first()?);
        if area.cells() > MAX_TURNED {
            return Err(Fault::excel(
                "So many cells can only be turned as values (xlPasteValues).",
            ));
        }
        for (row, col) in cells_of(area) {
            let place = Area::cell(first.top + (col - area.left), first.left + (row - area.top));
            if place.top >= MAX_ROWS || place.left >= MAX_COLS {
                return Err(Fault::excel("The copied cells do not fit there."));
            }
            self.tick()?;
            self.excel.book.copy(
                (source.sheet, Area::cell(row, col)),
                (target.sheet, place),
                "formats",
            )?;
        }
        Ok(())
    }

    fn paste_number_formats(&mut self, source: &Range, target: &Range) -> Res<()> {
        let source_area = source.first()?;
        for target_area in target.all()? {
            let area = Self::target_of(source_area, target_area)?;
            let area = self.used_part(target.sheet, area)?;
            self.charge_steps(area.cells() as usize)?;
            for (row, col) in cells_of(area) {
                let from = (
                    source_area.top + (row - area.top) % source_area.rows(),
                    source_area.left + (col - area.left) % source_area.cols(),
                );
                let book = &self.excel.book;
                let format = book
                    .model
                    .style(book.sheet(source.sheet)?.style_at(from.0, from.1))
                    .number_format
                    .clone();
                let own = &book
                    .model
                    .style(book.sheet(target.sheet)?.style_at(row, col))
                    .number_format;
                if *own != format {
                    let look = serde_json::Map::from_iter([(
                        "number_format".to_owned(),
                        Json::from(&*format),
                    )]);
                    self.excel
                        .book
                        .look(target.sheet, Area::cell(row, col), look)?;
                }
            }
        }
        Ok(())
    }

    /// Whole rows and columns end with the last cell that holds something.
    fn used_part(&mut self, sheet: u32, area: Area) -> Res<Area> {
        if !area.is_all_rows() && !area.is_all_cols() {
            return Ok(area);
        }
        let used = self
            .excel
            .book
            .sheet(sheet)?
            .stored_area()
            .unwrap_or(Area::cell(0, 0));
        Ok(Area {
            bottom: if area.is_all_rows() {
                used.bottom.max(area.top)
            } else {
                area.bottom
            },
            right: if area.is_all_cols() {
                used.right.max(area.left)
            } else {
                area.right
            },
            ..area
        })
    }

    /// Pastes values, which can be turned or added to what is there.
    fn paste_values(
        &mut self,
        source: &Range,
        target: &Range,
        operation: i32,
        skips: bool,
        turns: bool,
        keeps_formulas: bool,
    ) -> Res<()> {
        self.excel.book.calculate();
        let mut rows: Vec<Vec<(Value, Option<String>)>> = Vec::new();
        let areas = self.copied(source)?;
        let is_beside = areas.len() > 1
            && areas
                .windows(2)
                .all(|w| (w[0].top, w[0].bottom) == (w[1].top, w[1].bottom));
        for area in areas {
            let area = self.used_part(source.sheet, area)?;
            if area.cells() > super::super::book::MAX_WRITE {
                return Err(Fault::excel("Too many cells at once."));
            }
            self.charge_steps(area.cells() as usize)?;
            for row in area.top..=area.bottom {
                let mut line = Vec::with_capacity(area.cols() as usize);
                for col in area.left..=area.right {
                    let cell = self.excel.book.sheet(source.sheet)?.cell(row, col);
                    let formula = cell.and_then(|c| c.formula.as_deref());
                    if keeps_formulas && turns && formula.is_some() {
                        return Err(Fault::excel(
                            "Cells with formulas can only be turned as values (xlPasteValues).",
                        ));
                    }
                    let formula = formula.filter(|_| keeps_formulas).map(|f| {
                        let first = target.first().map_or((0, 0), |t| (t.top, t.left));
                        let (down, right) = (
                            i64::from(first.0) - i64::from(area.top),
                            i64::from(first.1) - i64::from(area.left),
                        );
                        copy_shift(f, down, right)
                    });
                    line.push((cell.map_or(Value::Empty, |c| from_model(&c.value)), formula));
                }
                match rows
                    .get_mut((row - area.top) as usize)
                    .filter(|_| is_beside)
                {
                    Some(known) => known.extend(line),
                    None => rows.push(line),
                }
            }
        }
        if turns {
            let columns = rows.first().map_or(0, Vec::len);
            rows = (0..columns)
                .map(|c| rows.iter().map(|r| r[c].clone()).collect())
                .collect();
        }
        let size = Area::new((0, 0), (rows.len() as u32 - 1, rows[0].len() as u32 - 1));
        for place in target.all()? {
            let place = Self::target_of(size, place)?;
            self.charge_steps(place.cells().min(1 << 30) as usize)?;
            for (row, col) in cells_of(place) {
                let (value, formula) = &rows[((row - place.top) % size.rows()) as usize]
                    [((col - place.left) % size.cols()) as usize];
                if skips && matches!(value, Value::Empty) {
                    continue;
                }
                let new = match formula {
                    Some(formula) if operation == -4142 => Written::Typed(format!("={formula}")),
                    _ => self.combined(target.sheet, row, col, operation, value)?,
                };
                self.excel.book.write(target.sheet, row, col, new)?;
            }
        }
        Ok(())
    }

    /// What a cell holds after a value was added to it, or put in its place.
    fn combined(
        &mut self,
        id: u32,
        row: u32,
        col: u32,
        operation: i32,
        value: &Value,
    ) -> Res<Written> {
        let (operator, sign) = match operation {
            2 => (Operator::Add, '+'),
            3 => (Operator::Subtract, '-'),
            4 => (Operator::Multiply, '*'),
            5 => (Operator::Divide, '/'),
            _ => {
                return Ok(match value {
                    // Copied text stays text, even when it looks like a number.
                    Value::Text(text) => Written::Text(text.to_string()),
                    value => self.written(value)?,
                });
            }
        };
        let cell = self.excel.book.sheet(id)?.cell(row, col);
        let formula = cell.and_then(|c| c.formula.clone());
        let old = cell.map_or(Value::Empty, |c| from_model(&c.value));
        let number = match value {
            Value::Empty => Value::Double(0.0),
            Value::Double(_) => value.clone(),
            _ => return self.written(&old),
        };
        if let Some(formula) = formula {
            let number = super::super::convert::to_double(&number)?;
            return Ok(Written::Typed(format!(
                "=({formula}){sign}{}",
                crate::sheets::numfmt::general(number)
            )));
        }
        let old = match old {
            Value::Empty => Value::Double(0.0),
            Value::Double(_) => old,
            other => return self.written(&other),
        };
        match calculate(operator, &old, &number, false, Mixed::ByKind) {
            Ok(value) => self.written(&value),
            Err(_) => Ok(Written::Typed("#DIV/0!".into())),
        }
    }

    pub(super) fn clear(&mut self, range: &Range, what: &str) -> Res {
        for area in range.all()? {
            let name = self.excel.book.name(range.sheet, area)?;
            self.excel
                .book
                .apply(json!({"op": "clear", "range": name, "what": what}))?;
        }
        Ok(Value::Bool(true))
    }

    /// Empties an area that becomes one cell, which keeps only the first content.
    fn keep_first(&mut self, id: u32, area: Area) -> Res<()> {
        let book = &mut self.excel.book;
        let sheet = book.sheet(id)?;
        let rows = sheet.rows.range(area.top..=area.bottom);
        let filled = rows.flat_map(|(row, data)| {
            let cells = data.cells_in(area.left, area.right).iter();
            cells.filter(|c| c.1.has_content()).map(move |c| (row, c.0))
        });
        let filled: Vec<(u32, u32)> = filled.collect();
        let first = (area.top, area.left);
        let Some(kept) = filled.first().copied() else {
            return Ok(());
        };
        if kept != first {
            let (from, to) = (Area::cell(kept.0, kept.1), Area::cell(first.0, first.1));
            book.copy((id, from), (id, to), "contents")?;
        }
        for (row, col) in filled.into_iter().filter(|c| *c != first) {
            self.excel.book.write(id, row, col, Written::Empty)?;
        }
        Ok(())
    }

    pub(super) fn clear_contents(&mut self, id: u32, area: Area) -> Res<()> {
        let sheet = self.excel.book.sheet(id)?;
        if sheet.pivots.iter().any(|p| p.frame().touches(area)) {
            // Whole pivot tables go with their cells.
            let name = self.excel.book.name(id, area)?;
            let op = json!({"op": "clear", "range": name, "what": "contents"});
            return self.excel.book.apply(op);
        }
        let sheet = self.excel.book.sheet(id)?;
        let rows = sheet.rows.range(area.top..=area.bottom);
        let filled: Vec<(u32, u32)> = rows
            .flat_map(|(row, data)| {
                let cells = data.cells_in(area.left, area.right).iter();
                cells.filter(|c| c.1.has_content()).map(move |c| (row, c.0))
            })
            .collect();
        self.charge_steps(filled.len())?;
        for (row, col) in filled {
            self.excel.book.write(id, row, col, Written::Empty)?;
        }
        Ok(())
    }

    fn insert(&mut self, range: &Range, args: &Args) -> Res {
        let [shift, _] = args.bind(["shift", "copyorigin"])?;
        let id = range.sheet;
        let copied = self.excel.clipboard.clone();
        let mut areas = range.all()?;
        // From the end, so that the others keep their place.
        areas.sort_by_key(|a| std::cmp::Reverse((a.top, a.left)));
        for area in areas {
            self.tick()?;
            if area.is_all_cols() || area.is_all_rows() {
                self.excel.book.shift(id, whole_lines(area, false))?;
            } else {
                let default = if area.rows() > area.cols() {
                    -4161
                } else {
                    -4121
                };
                let is_down = match self.long(&shift, default)? {
                    -4121 | -4162 => true,
                    -4161 | -4159 => false,
                    _ => return Err(Fault::new(1004)),
                };
                self.push_away(id, area, is_down)?;
            }
            if let Some((source, is_cut)) = &copied {
                let place =
                    self.excel
                        .new_range(id, vec![Area::cell(area.top, area.left)], By::Cells);
                if *is_cut {
                    let old = source.first()?;
                    self.move_cells(source, &place)?;
                    if old.is_all_cols() || old.is_all_rows() {
                        self.excel
                            .book
                            .shift(source.sheet, whole_lines(old, true))?;
                    }
                    self.excel.clipboard = None;
                } else {
                    self.copy_cells(source, &place, "all")?;
                }
            }
        }
        Ok(Value::Bool(true))
    }

    /// Makes room for new cells by moving those after them.
    pub(super) fn push_away(&mut self, id: u32, area: Area, is_down: bool) -> Res<()> {
        let used = self.excel.book.sheet(id)?.stored_area();
        let rest = used.and_then(|used| {
            let rest = if is_down {
                Area {
                    bottom: used.bottom,
                    ..area
                }
            } else {
                Area {
                    right: used.right,
                    ..area
                }
            };
            (rest.bottom >= rest.top && rest.right >= rest.left).then_some(rest)
        });
        if let Some(rest) = rest {
            let to = if is_down {
                Area::cell(area.bottom + 1, area.left)
            } else {
                Area::cell(area.top, area.right + 1)
            };
            let op = json!({
                "op": "move", "from": self.excel.book.name(id, rest)?, "to": self.excel.book.name(id, to)?,
            });
            self.excel.book.apply(op)?;
        }
        // New cells look like those before them.
        let before = if is_down {
            area.top.checked_sub(1).map(|row| Area {
                top: row,
                bottom: row,
                ..area
            })
        } else {
            area.left.checked_sub(1).map(|col| Area {
                left: col,
                right: col,
                ..area
            })
        };
        match before {
            Some(before) => self.excel.book.copy((id, before), (id, area), "formats"),
            None => Ok(()),
        }
    }

    fn delete(&mut self, range: &Range, args: &Args) -> Res {
        let [shift] = args.bind(["shift"])?;
        let id = range.sheet;
        let mut areas = range.all()?;
        areas.sort_by_key(|a| std::cmp::Reverse((a.top, a.left)));
        // Rows that lie next to each other go at once.
        let is_lines =
            areas.iter().all(|a| a.is_all_cols()) || areas.iter().all(|a| a.is_all_rows());
        if is_lines {
            let mut joined: Vec<Area> = Vec::new();
            for area in areas {
                match joined.last_mut() {
                    Some(last)
                        if area.intersect(*last).is_some()
                            || area.is_all_cols() && area.bottom + 1 == last.top
                            || area.is_all_rows()
                                && !area.is_all_cols()
                                && area.right + 1 == last.left =>
                    {
                        *last = last.union(area);
                    }
                    _ => joined.push(area),
                }
            }
            for area in joined {
                self.tick()?;
                self.excel.book.shift(id, whole_lines(area, true))?;
            }
            return Ok(Value::Bool(true));
        }
        for area in areas {
            self.tick()?;
            if area.is_all_cols() || area.is_all_rows() {
                self.excel.book.shift(id, whole_lines(area, true))?;
                continue;
            }
            if self.delete_table_rows(id, area)? {
                continue;
            }
            let default = if area.rows() > area.cols() {
                -4159
            } else {
                -4162
            };
            let is_up = match self.long(&shift, default)? {
                -4162 | -4121 => true,
                -4159 | -4161 => false,
                _ => return Err(Fault::new(1004)),
            };
            self.close_gap(id, area, is_up)?;
        }
        Ok(Value::Bool(true))
    }

    /// Takes cells away and moves those after them into their place.
    fn close_gap(&mut self, id: u32, area: Area, is_up: bool) -> Res<()> {
        let name = self.excel.book.name(id, area)?;
        self.excel
            .book
            .apply(json!({"op": "clear", "range": name, "what": "all"}))?;
        let Some(used) = self.excel.book.sheet(id)?.stored_area() else {
            return Ok(());
        };
        let rest = if is_up {
            Area {
                top: area.bottom + 1,
                bottom: used.bottom,
                ..area
            }
        } else {
            Area {
                left: area.right + 1,
                right: used.right,
                ..area
            }
        };
        if rest.top > rest.bottom || rest.left > rest.right {
            return Ok(());
        }
        let op = json!({
            "op": "move", "from": self.excel.book.name(id, rest)?,
            "to": self.excel.book.name(id, Area::cell(area.top, area.left))?,
        });
        self.excel.book.apply(op)
    }

    /// Copies the cells at one edge of a range to the rest of it.
    fn fill(&mut self, range: &Range, direction: &str) -> Res {
        for area in range.all()? {
            let (from, to) = match direction {
                "filldown" => (
                    Area {
                        bottom: area.top,
                        ..area
                    },
                    Area {
                        top: area.top + 1,
                        ..area
                    },
                ),
                "fillup" => (
                    Area {
                        top: area.bottom,
                        ..area
                    },
                    Area {
                        bottom: area.bottom.wrapping_sub(1),
                        ..area
                    },
                ),
                "fillright" => (
                    Area {
                        right: area.left,
                        ..area
                    },
                    Area {
                        left: area.left + 1,
                        ..area
                    },
                ),
                _ => (
                    Area {
                        left: area.right,
                        ..area
                    },
                    Area {
                        right: area.right.wrapping_sub(1),
                        ..area
                    },
                ),
            };
            let is_single = match direction {
                "filldown" | "fillup" => area.rows() == 1,
                _ => area.cols() == 1,
            };
            if !is_single {
                self.excel
                    .book
                    .copy((range.sheet, from), (range.sheet, to), "all")?;
            }
        }
        Ok(Value::Bool(true))
    }

    fn auto_fill(&mut self, range: &Range, args: &Args) -> Res {
        let [target, kind] = args.bind(["destination", "type"])?;
        let target = self.range_argument(&target)?;
        let kind = self.long(&kind, 0)?;
        let (from, all) = (range.first()?, target.first()?);
        let is_down = all.rows() > from.rows();
        let fits = if is_down {
            (from.left, from.right) == (all.left, all.right)
                && (from.top == all.top || from.bottom == all.bottom)
        } else {
            (from.top, from.bottom) == (all.top, all.bottom)
                && (from.left == all.left || from.right == all.right)
        };
        if !fits || !all.covers(from) || target.sheet != range.sheet {
            return Err(Fault::excel(
                "The destination has to start with the range and go on in one direction.",
            ));
        }
        if from == all {
            return Ok(Value::Bool(true));
        }
        let id = range.sheet;
        // Counted along the direction of the fill.
        let place = |line: u32, at: u32| if is_down { (at, line) } else { (line, at) };
        let (start, end) = if is_down {
            (from.top, from.bottom)
        } else {
            (from.left, from.right)
        };
        let (first, last) = if is_down {
            (all.top, all.bottom)
        } else {
            (all.left, all.right)
        };
        let count = end - start + 1;
        let what = match kind {
            3 => "formats",
            4 => "contents",
            _ => "all",
        };
        // The pattern is repeated so that it goes on from the cells it was taken from.
        let mut parts = Vec::new();
        if last > end {
            let whole = (last - end) / count * count;
            if whole > 0 {
                parts.push(((start, end), (end + 1, end + whole)));
            }
            if end + whole < last {
                parts.push((
                    (start, start + (last - end - whole) - 1),
                    (end + whole + 1, last),
                ));
            }
        }
        if first < start {
            let whole = (start - first) / count * count;
            let rest = start - first - whole;
            if rest > 0 {
                parts.push(((end + 1 - rest, end), (first, first + rest - 1)));
            }
            if whole > 0 {
                parts.push(((start, end), (first + rest, start - 1)));
            }
        }
        let span = |(a, b): (u32, u32)| {
            if is_down {
                Area {
                    top: a,
                    bottom: b,
                    ..from
                }
            } else {
                Area {
                    left: a,
                    right: b,
                    ..from
                }
            }
        };
        for (source, target) in &parts {
            self.excel
                .book
                .copy((id, span(*source)), (id, span(*target)), what)?;
        }
        if matches!(kind, 1 | 3) {
            return Ok(Value::Bool(true));
        }
        let lines = if is_down {
            from.left..=from.right
        } else {
            from.top..=from.bottom
        };
        self.charge_steps(all.cells() as usize)?;
        for line in lines {
            let mut source = Vec::new();
            for at in start..=end {
                let (row, col) = place(line, at);
                source.push(self.cell_value(id, row, col, true)?);
                let sheet = self.excel.book.sheet(id)?;
                if sheet.cell(row, col).is_some_and(|c| c.formula.is_some()) {
                    source.clear();
                    break;
                }
            }
            let Some(series) = Series::of(&source, kind) else {
                continue;
            };
            for at in (first..start).chain(end + 1..=last) {
                let value = series.at(i64::from(at) - i64::from(start));
                let (row, col) = place(line, at);
                let new = match value {
                    // The format was copied, so only the number is needed.
                    Value::Date(v) if !self.excel.book.model.date1904 => Written::Number(v, None),
                    Value::Text(text) => Written::Text(text.to_string()),
                    value => self.written(&value)?,
                };
                self.excel.book.write(id, row, col, new)?;
            }
        }
        Ok(Value::Bool(true))
    }

    fn text_to_columns(&mut self, range: &Range, args: &Args) -> Res {
        let names = [
            "destination",
            "datatype",
            "textqualifier",
            "consecutivedelimiter",
            "tab",
            "semicolon",
            "comma",
            "space",
            "other",
            "otherchar",
            "fieldinfo",
            "decimalseparator",
            "thousandsseparator",
            "trailingminusnumbers",
        ];
        let values = args.bind(names)?;
        let [
            target,
            kind,
            qualifier,
            joins,
            tab,
            semicolon,
            comma,
            space,
            other,
            other_char,
            fields,
            ..,
        ] = &values;
        if self.long(kind, 1)? != 1 {
            return Err(Fault::excel(
                "Text can only be split at signs here, not at fixed widths.",
            ));
        }
        let mut signs = Vec::new();
        for (value, sign) in [(tab, '\t'), (semicolon, ';'), (comma, ','), (space, ' ')] {
            if self.truth(value, false)? {
                signs.push(sign);
            }
        }
        if self.truth(other, false)? {
            signs.extend(self.text(other_char)?.chars().next());
        }
        let quote = match self.long(qualifier, 1)? {
            1 => Some('"'),
            2 => Some('\''),
            _ => None,
        };
        let joins = self.truth(joins, false)?;
        // How each column is read: 2 is text and 9 leaves it out.
        let mut kinds = std::collections::HashMap::new();
        if let Value::Array(list) = fields {
            for (i, item) in list.values().iter().enumerate() {
                if let Value::Array(pair) = item
                    && let [column, kind] = pair.values()
                {
                    kinds.insert(to_long(column)?, to_long(kind)?);
                } else {
                    kinds.insert(i as i32 + 1, to_long(item)?);
                }
            }
        }
        let area = self.used_part(range.sheet, range.first()?)?;
        if area.cols() != 1 {
            return Err(Fault::excel("Only one column can be split at a time."));
        }
        let target = if target.is_missing() {
            range.clone()
        } else {
            self.range_argument(target)?
        };
        let first = target.first()?;
        for row in area.top..=area.bottom {
            self.tick()?;
            let value = self.cell_value(range.sheet, row, area.left, false)?;
            let text = self.text(&value)?;
            let mut col = first.left;
            for (i, part) in split(&text, &signs, quote, joins).into_iter().enumerate() {
                let kind = kinds.get(&(i as i32 + 1)).copied().unwrap_or(1);
                if kind == 9 {
                    continue;
                }
                if col >= MAX_COLS {
                    break;
                }
                let new = if kind == 2 {
                    Written::Text(part)
                } else {
                    Written::Typed(part)
                };
                self.excel
                    .book
                    .write(target.sheet, first.top + (row - area.top), col, new)?;
                col += 1;
            }
        }
        Ok(Value::Bool(true))
    }

    pub(super) fn comment_get(&mut self, range: &Range, name: &str) -> Res {
        let area = range.first()?;
        let comments = &self.excel.book.sheet(range.sheet)?.comments;
        let found = comments
            .iter()
            .find(|c| (c.row, c.col) == (area.top, area.left));
        let comment = found.ok_or_else(|| Fault::new(91))?;
        match name {
            "" | "text" => Ok(comment.text.as_str().into()),
            "parent" => object(Thing::Range(range.clone())),
            _ => no_member(),
        }
    }
}

/// The rows of areas that are not hidden.
pub(super) fn visible_rows(sheet: &Sheet, areas: &[Area]) -> Vec<Area> {
    let mut out: Vec<Area> = Vec::new();
    for area in areas {
        let mut start = area.top;
        let hidden = sheet
            .rows
            .range(area.top..=area.bottom)
            .filter(|r| r.1.hidden)
            .map(|r| r.0);
        for row in hidden {
            if row > start {
                out.push(Area {
                    top: start,
                    bottom: row - 1,
                    ..*area
                });
            }
            start = row + 1;
        }
        if start <= area.bottom {
            out.push(Area {
                top: start,
                ..*area
            });
        }
    }
    out
}

pub(super) fn cells_of(area: Area) -> impl Iterator<Item = (u32, u32)> {
    (area.top..=area.bottom)
        .flat_map(move |row| (area.left..=area.right).map(move |col| (row, col)))
}

/// Rows or columns that are added or removed.
fn whole_lines(area: Area, delete: bool) -> Shift {
    let columns = !area.is_all_cols();
    Shift {
        columns,
        at: if columns { area.left } else { area.top },
        count: if columns { area.cols() } else { area.rows() },
        delete,
    }
}

fn split(text: &str, signs: &[char], quote: Option<char>, joins: bool) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut is_quoted = false;
    let mut after_sign = false;
    for c in text.chars() {
        let part_is_empty = parts.last().is_none_or(String::is_empty);
        if Some(c) == quote && (is_quoted || part_is_empty) {
            is_quoted = !is_quoted;
        } else if signs.contains(&c) && !is_quoted {
            if !(joins && after_sign) {
                parts.push(String::new());
            }
            after_sign = true;
            continue;
        } else if let Some(part) = parts.last_mut() {
            part.push(c);
        }
        after_sign = false;
    }
    parts
}

/// How a fill goes on.
enum Series {
    Numbers {
        first: f64,
        step: f64,
        is_date: bool,
    },
    Growth {
        first: f64,
        factor: f64,
    },
    Months {
        first: f64,
        step: i32,
    },
    Weekdays {
        first: f64,
    },
    /// Text that ends with a number.
    Text {
        start: String,
        first: i64,
        step: i64,
    },
    List {
        names: &'static [&'static str],
        first: usize,
        is_short: bool,
    },
}

impl Series {
    fn of(cells: &[Value], kind: i32) -> Option<Self> {
        let is_date = matches!(cells.first()?, Value::Date(_));
        let numbers: Option<Vec<f64>> = cells
            .iter()
            .map(|c| match c {
                Value::Double(v) | Value::Date(v) => Some(*v),
                _ => None,
            })
            .collect();
        if let Some(numbers) = numbers {
            let (first, count) = (numbers[0], numbers.len());
            return match kind {
                7 if is_date => Some(Self::Months { first, step: 1 }),
                8 if is_date => Some(Self::Months { first, step: 12 }),
                6 if is_date => Some(Self::Weekdays { first }),
                10 if count > 1 && first != 0.0 => Some(Self::Growth {
                    first,
                    factor: numbers[1] / first,
                }),
                _ if count == 1 => {
                    let goes_on = is_date || matches!(kind, 2 | 5 | 9);
                    goes_on.then_some(Self::Numbers {
                        first,
                        step: 1.0,
                        is_date,
                    })
                }
                _ => {
                    // The line that fits best, which goes through all cells when they are even.
                    let n = count as f64;
                    let (mean_x, mean_y) = ((n - 1.0) / 2.0, numbers.iter().sum::<f64>() / n);
                    let (mut above, mut below) = (0.0, 0.0);
                    for (i, y) in numbers.iter().enumerate() {
                        let x = i as f64 - mean_x;
                        above += x * (y - mean_y);
                        below += x * x;
                    }
                    let step = above / below;
                    Some(Self::Numbers {
                        first: mean_y - step * mean_x,
                        step,
                        is_date,
                    })
                }
            };
        }
        let Value::Text(text) = &cells[0] else {
            return None;
        };
        for names in [&MONTHS[..], &DAYS[..]] {
            for is_short in [false, true] {
                let find = |n: &&&str| {
                    if is_short {
                        n[..3].eq_ignore_ascii_case(text)
                    } else {
                        n.eq_ignore_ascii_case(text)
                    }
                };
                if cells.len() == 1
                    && let Some(at) = names.iter().position(|n| find(&n))
                {
                    return Some(Self::List {
                        names,
                        first: at,
                        is_short,
                    });
                }
            }
        }
        let (start, first) = ending_number(text)?;
        let step = match cells.get(1) {
            None => 1,
            Some(Value::Text(next)) => {
                let (other, next) = ending_number(next)?;
                (other == start).then(|| next - first)?
            }
            Some(_) => return None,
        };
        Some(Self::Text {
            start: start.to_owned(),
            first,
            step,
        })
    }

    fn at(&self, at: i64) -> Value {
        match self {
            Self::Numbers {
                first,
                step,
                is_date,
            } => {
                let value = first + step * at as f64;
                // Fifteen digits, so that steps of 0.1 do not end in 0.30000000000000004.
                let value = format!("{value:.14e}").parse().unwrap_or(value);
                if *is_date {
                    Value::Date(value)
                } else {
                    Value::Double(value)
                }
            }
            Self::Growth { first, factor } => Value::Double(first * factor.powi(at as i32)),
            Self::Months { first, step } => {
                let months = i64::from(*step) * at;
                let date = super::super::dates::add_months(*first, months);
                Value::Date(date.unwrap_or(*first))
            }
            Self::Weekdays { first } => {
                let step = at.signum() as f64;
                // Day 1 is a Sunday, and 7 and 0 are Saturdays.
                let is_weekend = |date: f64| matches!((date.floor() as i64).rem_euclid(7), 0 | 1);
                let mut date = *first;
                while at != 0 && is_weekend(date) {
                    date -= step;
                }
                date += (at / 5 * 7) as f64;
                for _ in 0..(at % 5).abs() {
                    date += step;
                    while is_weekend(date) {
                        date += step;
                    }
                }
                Value::Date(date)
            }
            Self::Text { start, first, step } => {
                format!("{start}{}", first.saturating_add(step.saturating_mul(at))).into()
            }
            Self::List {
                names,
                first,
                is_short,
            } => {
                let name = names[(*first as i64 + at).rem_euclid(names.len() as i64) as usize];
                if *is_short {
                    name[..3].into()
                } else {
                    name.into()
                }
            }
        }
    }
}

fn ending_number(text: &str) -> Option<(&str, i64)> {
    let start = text.trim_end_matches(|c: char| c.is_ascii_digit());
    let digits = &text[start.len()..];
    // Zeros in front, as in a part number, would be lost.
    if digits.is_empty() || digits.len() > 1 && digits.starts_with('0') {
        return None;
    }
    digits.parse().ok().map(|n| (start, n))
}
