//! Sorting, and rows that appear twice.

use std::collections::HashSet;

use serde_json::{Value as Json, json};

use super::super::book::Written;
use super::super::convert::{to_long, to_text};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::{Array, Value};
use super::range::region;
use super::{Range, Thing, color_text, from_model, no_member, object};
use crate::sheets::formula::rewrite::copy_shift;
use crate::sheets::model::{self, Area, col_name};

const DESCENDING: i32 = 2;
const LEFT_TO_RIGHT: i32 = 2;
const MAX_KEYS: usize = 64;
const MAX_ITEMS: usize = 254;

/// The lists that Excel always knows, by their number.
const LISTS: [&str; 4] = [
    "Sun,Mon,Tue,Wed,Thu,Fri,Sat",
    "Sunday,Monday,Tuesday,Wednesday,Thursday,Friday,Saturday",
    "Jan,Feb,Mar,Apr,May,Jun,Jul,Aug,Sep,Oct,Nov,Dec",
    "January,February,March,April,May,June,July,August,September,October,November,December",
];

/// What a sort looks at: values, or the color of cells or their text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum SortOn {
    #[default]
    Values,
    Fill,
    FontColor,
}

#[derive(Debug, Clone)]
struct SortKey {
    range: Range,
    is_descending: bool,
    on: SortOn,
    color: Value,
    order: Vec<String>,
    as_numbers: bool,
}

impl SortKey {
    fn new(range: Range, is_descending: bool) -> Self {
        Self {
            range,
            is_descending,
            on: SortOn::Values,
            color: Value::Missing,
            order: Vec::new(),
            as_numbers: false,
        }
    }
}

/// How a sheet is sorted by its Sort object.
#[derive(Debug, Clone, Default)]
pub struct Sorting {
    keys: Vec<SortKey>,
    area: Option<Range>,
    /// 1 when the first row stays, 2 when not, and 0 to look at the cells.
    header: i32,
    match_case: bool,
    is_across: bool,
}

impl Machine<'_> {
    /// Range.Sort
    pub(super) fn range_sort(&mut self, range: &Range, args: &Args) -> Res {
        let names = [
            "key1",
            "order1",
            "key2",
            "type",
            "order2",
            "key3",
            "order3",
            "header",
            "ordercustom",
            "matchcase",
            "orientation",
            "sortmethod",
            "dataoption1",
            "dataoption2",
            "dataoption3",
        ];
        let values = args.bind(names)?;
        let [
            key1,
            order1,
            key2,
            _,
            order2,
            key3,
            order3,
            header,
            custom,
            match_case,
            orientation,
            _,
            option1,
            option2,
            option3,
        ] = &values;
        let area = range.first()?;
        let sheet = self.excel.book.sheet(range.sheet)?;
        let area = if area.cells() == 1 {
            region(sheet, area)
        } else {
            area
        };
        let mut sorting = Sorting {
            header: self.long(header, 2)?,
            match_case: self.truth(match_case, false)?,
            is_across: self.long(orientation, 1)? == LEFT_TO_RIGHT,
            ..Sorting::default()
        };
        for (key, order, option) in [
            (key1, order1, option1),
            (key2, order2, option2),
            (key3, order3, option3),
        ] {
            if key.is_missing() {
                continue;
            }
            let key = match key {
                Value::Object(_) => self.range_argument(key)?,
                key => {
                    let text = self.text(key)?;
                    self.key_named(range.sheet, area, &text)?
                }
            };
            let mut key = SortKey::new(key, self.long(order, 1)? == DESCENDING);
            key.as_numbers = self.long(option, 0)? == 1;
            sorting.keys.push(key);
        }
        // The normal order is 1, so the lists start at 2. They are for the first key.
        let list = self.long(custom, 1)?;
        if list > 1
            && let Some(key) = sorting.keys.first_mut()
        {
            key.order = self.excel.custom_list(list - 1)?;
        }
        self.sort_area(range.sheet, area, &sorting)?;
        Ok(Value::Bool(true))
    }

    /// A key given as text: an address, a name, or what the first row has for a column.
    fn key_named(&mut self, id: u32, area: Area, text: &str) -> Res<Range> {
        let book = &self.excel.book;
        let sheet = book.sheet(id)?;
        let mut headers = (area.left..=area.right).filter(|col| {
            let cell = sheet.cell(area.top, *col);
            cell.is_some_and(|c| book.model.shown(c).text.eq_ignore_ascii_case(text))
        });
        let header = headers.next();
        match self.sheet_range(id, text) {
            Ok(found) => self.range_argument(&found),
            Err(fault) => {
                let col = header.ok_or(fault)?;
                let cell = Area::cell(area.top, col);
                Ok(self.excel.new_range(id, vec![cell], super::By::Cells))
            }
        }
    }

    fn sort_area(&mut self, id: u32, area: Area, sorting: &Sorting) -> Res<()> {
        let sheet = self.excel.book.sheet(id)?;
        let area = match sheet.stored_area() {
            Some(used) if area.is_all_rows() || area.is_all_cols() => match area.intersect(used) {
                Some(area) => area,
                None => return Ok(()),
            },
            _ => area,
        };
        let has_header = match sorting.header {
            1 => true,
            0 => !sorting.is_across && looks_like_header(sheet, area),
            _ => false,
        };
        let mut by = Vec::new();
        for key in &sorting.keys {
            by.push(sort_item(key, area, sorting.is_across)?);
        }
        if by.is_empty() {
            by.push(if sorting.is_across {
                json!({"row": area.top + 1})
            } else {
                json!({"column": col_name(area.left)})
            });
        }
        let lines = if sorting.is_across {
            area.cols()
        } else {
            area.rows()
        };
        if lines <= 1 + u32::from(has_header) {
            return Ok(());
        }
        self.charge_steps(area.cells() as usize)?;
        let range = self.excel.book.name(id, area)?;
        let mut op = json!({"op": "sort", "range": range, "by": by, "header": has_header});
        if sorting.match_case {
            op["match_case"] = true.into();
        }
        if sorting.is_across {
            op["across"] = true.into();
        }
        self.excel.book.apply(op)
    }

    pub(super) fn sort_get(
        &mut self,
        sheet: u32,
        table: Option<&str>,
        name: &str,
        args: &Args,
    ) -> Res {
        if let Some(table) = table {
            // A table is always sorted as a whole, below its header.
            let (_, table) = self.table(table)?;
            let area = Area {
                bottom: table.area.bottom - table.totals_rows,
                ..table.area
            };
            let range = self.excel.new_range(sheet, vec![area], super::By::Cells);
            let sorting = self.excel.sorting.entry(sheet).or_default();
            sorting.area = Some(range);
            sorting.header = 1;
        }
        let sorting = self.excel.sorting.entry(sheet).or_default();
        match name {
            "sortfields" => object(Thing::SortFields(sheet)),
            "setrange" => {
                let [range] = args.bind(["rng"])?;
                let range = self.range_argument(&range)?;
                self.excel.sorting.entry(sheet).or_default().area = Some(range);
                Ok(Value::Empty)
            }
            "rng" => {
                let range = sorting.area.clone().ok_or_else(|| Fault::new(91))?;
                object(Thing::Range(range))
            }
            "header" => Ok(Value::Long(sorting.header)),
            "matchcase" => Ok(sorting.match_case.into()),
            "orientation" => Ok(Value::Long(if sorting.is_across {
                LEFT_TO_RIGHT
            } else {
                1
            })),
            "sortmethod" => Ok(Value::Long(1)),
            "apply" => {
                let sorting = sorting.clone();
                let area = sorting
                    .area
                    .as_ref()
                    .ok_or_else(|| Fault::excel("Set the cells to sort first (Sort.SetRange)."))?;
                self.sort_area(area.sheet, area.first()?, &sorting)?;
                Ok(Value::Empty)
            }
            _ => no_member(),
        }
    }

    pub(super) fn sort_put(&mut self, sheet: u32, name: &str, value: &Value) -> Res<()> {
        let number = to_long(value)?;
        let sorting = self.excel.sorting.entry(sheet).or_default();
        match name {
            "header" => sorting.header = number,
            "matchcase" => sorting.match_case = number != 0,
            "orientation" => sorting.is_across = number == LEFT_TO_RIGHT,
            // Only for Chinese, by sound or by strokes.
            "sortmethod" => {}
            _ => return no_member(),
        }
        Ok(())
    }

    pub(super) fn sort_fields_get(&mut self, sheet: u32, name: &str, args: &Args) -> Res {
        let sorting = self.excel.sorting.entry(sheet).or_default();
        match name {
            "count" => Ok(sorting.keys.len().into()),
            "clear" => {
                sorting.keys.clear();
                Ok(Value::Empty)
            }
            "" | "item" => {
                let count = sorting.keys.len() as i32;
                let [index] = args.bind(["index"])?;
                let index = self.long(&index, 0)?;
                if !(1..=count).contains(&index) {
                    return Err(Fault::new(9));
                }
                object(Thing::SortField(sheet, index as usize - 1))
            }
            "add" | "add2" => {
                let count = sorting.keys.len();
                let [key, on, order, custom, option, _] = args.bind([
                    "key",
                    "sorton",
                    "order",
                    "customorder",
                    "dataoption",
                    "subfield",
                ])?;
                if count >= MAX_KEYS {
                    return Err(Fault::excel("A sort can have at most 64 keys."));
                }
                let descending = self.long(&order, 1)? == DESCENDING;
                let mut new = SortKey::new(self.range_argument(&key)?, descending);
                new.on = sort_on(self.long(&on, 0)?)?;
                new.order = self.own_order(custom)?;
                new.as_numbers = self.long(&option, 0)? == 1;
                self.excel.sorting.entry(sheet).or_default().keys.push(new);
                object(Thing::SortField(sheet, count))
            }
            _ => no_member(),
        }
    }

    /// An order such as "Low,Medium,High", or the number of a list.
    fn own_order(&mut self, custom: Value) -> Res<Vec<String>> {
        match self.plain(custom)? {
            Value::Missing | Value::Empty => Ok(Vec::new()),
            Value::Text(text) if text.trim().is_empty() => Ok(Vec::new()),
            Value::Text(text) if text.parse::<i32>().is_err() => items(&text),
            number => self.excel.custom_list(to_long(&number)?),
        }
    }

    fn sort_key(&mut self, sheet: u32, at: usize) -> Res<&mut SortKey> {
        let sorting = self.excel.sorting.get_mut(&sheet);
        let key = sorting.and_then(|s| s.keys.get_mut(at));
        key.ok_or_else(|| Fault::with(424, "The sort key was deleted."))
    }

    pub(super) fn sort_field_get(&mut self, sheet: u32, at: usize, name: &str, args: &Args) -> Res {
        let key = self.sort_key(sheet, at)?;
        Ok(match name {
            "key" => return object(Thing::Range(key.range.clone())),
            "order" => Value::Long(if key.is_descending { DESCENDING } else { 1 }),
            "sorton" => Value::Long(match key.on {
                SortOn::Values => 0,
                SortOn::Fill => 1,
                SortOn::FontColor => 2,
            }),
            "customorder" => Value::text(key.order.join(",")),
            "dataoption" => Value::Long(key.as_numbers.into()),
            "priority" => Value::Long(at as i32 + 1),
            "sortonvalue" => return object(Thing::SortColor(sheet, at)),
            "delete" => {
                self.sort_key(sheet, at)?;
                if let Some(sorting) = self.excel.sorting.get_mut(&sheet) {
                    sorting.keys.remove(at);
                }
                Value::Empty
            }
            "modifykey" => {
                let [range] = args.bind(["key"])?;
                let range = self.range_argument(&range)?;
                self.sort_key(sheet, at)?.range = range;
                Value::Empty
            }
            "seticon" => return Err(Fault::excel("Cells cannot be sorted by icons here.")),
            _ => return no_member(),
        })
    }

    pub(super) fn sort_field_put(
        &mut self,
        sheet: u32,
        at: usize,
        name: &str,
        value: Value,
    ) -> Res<()> {
        match name {
            "order" => {
                let descending = to_long(&value)? == DESCENDING;
                self.sort_key(sheet, at)?.is_descending = descending;
            }
            "sorton" => {
                let on = sort_on(to_long(&value)?)?;
                self.sort_key(sheet, at)?.on = on;
            }
            "customorder" => {
                let order = self.own_order(value)?;
                self.sort_key(sheet, at)?.order = order;
            }
            "dataoption" => {
                let as_numbers = to_long(&value)? == 1;
                self.sort_key(sheet, at)?.as_numbers = as_numbers;
            }
            "priority" => {
                let count = self.excel.sorting.get(&sheet).map_or(0, |s| s.keys.len());
                let new = to_long(&value)?;
                self.sort_key(sheet, at)?;
                if !(1..=count as i32).contains(&new) {
                    return Err(Fault::new(9));
                }
                if let Some(sorting) = self.excel.sorting.get_mut(&sheet) {
                    let key = sorting.keys.remove(at);
                    sorting.keys.insert(new as usize - 1, key);
                }
            }
            _ => return no_member(),
        }
        Ok(())
    }

    /// SortField.SortOnValue, which has the color to look for.
    pub(super) fn sort_color_get(&mut self, sheet: u32, at: usize, name: &str) -> Res {
        let key = self.sort_key(sheet, at)?;
        match name {
            "color" | "" if !key.color.is_missing() => Ok(key.color.clone()),
            "color" | "" => Ok(Value::Long(0)),
            _ => no_member(),
        }
    }

    pub(super) fn sort_color_put(
        &mut self,
        sheet: u32,
        at: usize,
        name: &str,
        value: Value,
    ) -> Res<()> {
        if name != "color" {
            return no_member();
        }
        self.sort_key(sheet, at)?.color = value;
        Ok(())
    }

    /// The members of Application about own orders.
    pub(super) fn custom_lists(&mut self, name: &str, args: &Args) -> Res {
        let known = LISTS.len() + self.excel.custom_lists.len();
        match name {
            "customlistcount" => Ok(known.into()),
            "addcustomlist" => {
                let [list, _] = args.bind(["listarray", "byrow"])?;
                let list = match self.plain(list)? {
                    Value::Array(list) => {
                        let texts = list.values().iter().map(|v| Ok(to_text(v)?.to_string()));
                        checked(texts.collect::<Res<Vec<_>>>()?)?
                    }
                    list => items(&to_text(&list)?)?,
                };
                if self.excel.custom_lists.len() >= MAX_ITEMS {
                    return Err(Fault::excel("There are too many lists."));
                }
                self.excel.custom_lists.push(list);
                Ok(Value::Empty)
            }
            "deletecustomlist" => {
                let [number] = args.bind(["listnum"])?;
                let number = self.long(&number, 0)?;
                let own = usize::try_from(number - 1 - LISTS.len() as i32).ok();
                let own = own.filter(|at| *at < self.excel.custom_lists.len());
                let own = own.ok_or_else(|| Fault::excel("This list cannot be deleted."))?;
                self.excel.custom_lists.remove(own);
                Ok(Value::Empty)
            }
            "getcustomlistcontents" => {
                let [number] = args.bind(["listnum"])?;
                let number = self.long(&number, 0)?;
                let list = self.excel.custom_list(number)?;
                let list = list.into_iter().map(Value::text).collect();
                Ok(Value::Array(Array::list(1, list)?.into()))
            }
            _ => {
                let [list] = args.bind(["listarray"])?;
                let Value::Array(list) = self.plain(list)? else {
                    return Err(Fault::new(13));
                };
                let texts = list.values().iter().map(|v| Ok(to_text(v)?.to_lowercase()));
                let wanted = texts.collect::<Res<Vec<_>>>()?.join(",");
                let found = (1..=known as i32).find(|n| {
                    let list = self.excel.custom_list(*n);
                    list.is_ok_and(|l| l.join(",").to_lowercase() == wanted)
                });
                Ok(Value::Long(found.unwrap_or(0)))
            }
        }
    }

    pub(super) fn remove_duplicates(&mut self, range: &Range, args: &Args) -> Res {
        let [columns, header] = args.bind(["columns", "header"])?;
        let id = range.sheet;
        let area = range.first()?;
        let sheet = self.excel.book.sheet(id)?;
        let area = if area.cells() == 1 {
            region(sheet, area)
        } else {
            area
        };
        let Some(area) = sheet.stored_area().and_then(|used| area.intersect(used)) else {
            return Ok(Value::Empty);
        };
        let has_header = match self.long(&header, 2)? {
            1 => true,
            0 => looks_like_header(self.excel.book.sheet(id)?, area),
            _ => false,
        };
        let columns = self.plain(columns)?;
        let mut keys = Vec::new();
        match &columns {
            Value::Missing => keys.extend(area.left..=area.right),
            Value::Array(list) => {
                for column in list.values() {
                    keys.push(area.left + (to_long(column)? - 1).max(0) as u32);
                }
            }
            column => keys.push(area.left + (to_long(column)? - 1).max(0) as u32),
        }
        if keys.iter().any(|k| *k > area.right) {
            return Err(Fault::excel("The range has fewer columns than that."));
        }
        self.excel.book.calculate();
        self.charge_steps(area.cells() as usize)?;
        let top = area.top + u32::from(has_header);
        let mut seen = HashSet::new();
        let mut kept = Vec::new();
        for row in top..=area.bottom {
            let book = &self.excel.book;
            let sheet = book.sheet(id)?;
            let key: Vec<String> = keys
                .iter()
                .map(|col| {
                    sheet
                        .cell(row, *col)
                        .map(|c| book.model.shown(c).text.to_lowercase())
                        .unwrap_or_default()
                })
                .collect();
            if seen.insert(key) {
                kept.push(row);
            }
        }
        if kept.len() == (area.bottom + 1 - top) as usize {
            return Ok(Value::Empty);
        }
        for row in top..=area.bottom {
            let source = kept.get((row - top) as usize).copied();
            if source == Some(row) {
                continue;
            }
            for col in area.left..=area.right {
                let cell =
                    source.and_then(|r| self.excel.book.sheet(id).ok()?.cell(r, col).cloned());
                let new = match cell {
                    None => Written::Empty,
                    Some(cell) => match (&cell.formula, from_model(&cell.value)) {
                        (Some(f), _) => {
                            let up = i64::from(row) - i64::from(source.unwrap_or(row));
                            Written::Typed(format!("={}", copy_shift(f, up, 0)))
                        }
                        (None, Value::Text(text)) => Written::Text(text.to_string()),
                        (None, value) => self.written(&value)?,
                    },
                };
                self.excel.book.write(id, row, col, new)?;
            }
        }
        Ok(Value::Empty)
    }
}

/// Whether the first row names the columns: it holds only text, and the next row does not.
fn looks_like_header(sheet: &model::Sheet, area: Area) -> bool {
    if area.rows() < 2 {
        return false;
    }
    let is_text = |row: u32, col: u32| {
        matches!(
            sheet.cell(row, col).map(|c| &c.value),
            Some(model::Value::Text(_))
        )
    };
    let mut cols = area.left..=area.right;
    cols.clone().all(|c| is_text(area.top, c)) && !cols.all(|c| is_text(area.top + 1, c))
}

fn sort_on(number: i32) -> Res<SortOn> {
    match number {
        0 => Ok(SortOn::Values),
        1 => Ok(SortOn::Fill),
        2 => Ok(SortOn::FontColor),
        _ => Err(Fault::excel("Cells cannot be sorted by icons here.")),
    }
}

fn checked(items: Vec<String>) -> Res<Vec<String>> {
    if items.len() > MAX_ITEMS || items.iter().any(|i| i.chars().count() > 255) {
        return Err(Fault::excel(
            "An own order has at most 254 items of 255 characters.",
        ));
    }
    Ok(items)
}

fn items(text: &str) -> Res<Vec<String>> {
    let items = text.split(',').map(|i| i.trim().to_owned());
    checked(
        items
            .filter(|i| !i.is_empty())
            .take(MAX_ITEMS + 1)
            .collect(),
    )
}

/// A key as the operation writes it.
fn sort_item(key: &SortKey, area: Area, is_across: bool) -> Res<Json> {
    let own = key.range.first()?;
    let (line, first, last) = if is_across {
        (own.top, area.top, area.bottom)
    } else {
        (own.left, area.left, area.right)
    };
    if !(first..=last).contains(&line) {
        return Err(Fault::excel(
            "The key of the sort is outside of the sorted cells.",
        ));
    }
    let mut item = if is_across {
        json!({"row": line + 1})
    } else {
        json!({"column": col_name(line)})
    };
    if key.is_descending {
        item["descending"] = true.into();
    }
    if key.as_numbers {
        item["text_as_numbers"] = true.into();
    }
    if !key.order.is_empty() {
        item["order"] = json!(key.order);
    }
    if key.on != SortOn::Values {
        let color = if key.color.is_missing() {
            "none".into()
        } else {
            color_text(&key.color)?
        };
        let name = if key.on == SortOn::Fill {
            "fill"
        } else {
            "font_color"
        };
        item[name] = color.into();
    }
    Ok(item)
}

impl super::Excel<'_> {
    /// The items of a list by its number from 1 on.
    fn custom_list(&self, number: i32) -> Res<Vec<String>> {
        let at = usize::try_from(number - 1).ok();
        let own = |at: usize| self.custom_lists.get(at.checked_sub(LISTS.len())?).cloned();
        let list = at.and_then(|at| match LISTS.get(at) {
            Some(list) => Some(list.split(',').map(str::to_owned).collect()),
            None => own(at),
        });
        list.ok_or_else(|| Fault::excel(format!("There is no list {number} to sort by.")))
    }
}
