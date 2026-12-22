//! The workbook, its sheets, its names, and the links on a sheet.

use serde_json::json;

use super::super::convert::{to_double, to_long, to_text};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::objects::Object;
use super::super::value::Value;
use super::filters::{FilterOf, FilterThing};
use super::pivots::PivotThing;
use super::{By, Range, SheetKind, Thing, color_number, color_text, no_member, object};
use crate::sheets::formula::rewrite::quote_sheet;
use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS, Visibility};

const PROTECTION: &str = "Protection of sheets and workbooks was left as it is.";

impl Machine<'_> {
    pub(super) fn workbook_get(&mut self, name: &str, args: &Args) -> Res {
        match name {
            "" | "name" | "fullname" => Ok(self.excel.file_name.as_str().into()),
            "path" => Ok("".into()),
            "codename" => Ok(self.excel.workbook_module.as_str().into()),
            "sheets" => self.sheet_list(SheetKind::All, args),
            "worksheets" => self.sheet_list(SheetKind::Worksheets, args),
            "charts" => self.sheet_list(SheetKind::Charts, args),
            "activesheet" => object(Thing::Sheet(self.excel.active)),
            "pivotcaches" => object(Thing::Pivot(PivotThing::Caches)),
            "refreshall" => self.refresh_all(),
            "names" => {
                if args.is_empty() {
                    return object(Thing::Names);
                }
                self.names_get("item", args)
            }
            "windows" => {
                args.all();
                object(Thing::Window)
            }
            "date1904" => Ok(Value::Bool(self.excel.book.model.date1904)),
            "hasvbproject" | "saved" => Ok(Value::Bool(true)),
            "readonly" | "protectstructure" | "protectwindows" => Ok(Value::Bool(false)),
            "parent" => Ok(Value::Object(self.excel.application())),
            "activate" => Ok(Value::Empty),
            "save" => {
                self.excel
                    .note("The workbook is saved when the macro has finished.");
                Ok(Value::Empty)
            }
            "protect" | "unprotect" => {
                args.all();
                self.excel.note(PROTECTION);
                Ok(Value::Empty)
            }
            "close" => self.refuse("close workbooks (Workbook.Close)"),
            "saveas" | "savecopyas" | "exportasfixedformat" => {
                self.refuse(&format!("write other files (Workbook.{name})"))
            }
            "printout" | "printpreview" => self.refuse("print (Workbook.PrintOut)"),
            "sendmail" | "sendforreview" | "followhyperlink" => {
                self.refuse(&format!("use the internet or mail (Workbook.{name})"))
            }
            "connections" | "queries" | "updatelink" | "linksources" => {
                self.refuse(&format!("load data from outside (Workbook.{name})"))
            }
            "vbproject" => self.refuse("change macros (Workbook.VBProject)"),
            "builtindocumentproperties" | "customdocumentproperties" => {
                self.refuse("read who wrote the file (document properties)")
            }
            _ => no_member(),
        }
    }

    pub(super) fn workbook_put(&mut self, name: &str, _: Value) -> Res<()> {
        match name {
            "saved" | "checkcompatibility" | "precisionasdisplayed" | "updatelinks" => Ok(()),
            _ => no_member(),
        }
    }

    fn sheet_list(&mut self, kind: SheetKind, args: &Args) -> Res {
        if args.is_empty() {
            return object(Thing::Sheets(kind));
        }
        self.sheets_get(&kind, "item", args)
    }

    fn sheets_of(&self, kind: &SheetKind) -> Vec<u32> {
        if let SheetKind::Listed(sheets) = kind {
            return sheets.to_vec();
        }
        let sheets = self.excel.book.model.sheets.iter().enumerate();
        // A sheet that is only a chart has no cells to work with, so it is not offered.
        let fits = sheets.filter(|(_, s)| match kind {
            SheetKind::All | SheetKind::Listed(_) => true,
            SheetKind::Worksheets => !s.part.contains("chartsheets"),
            SheetKind::Charts => s.part.contains("chartsheets"),
        });
        fits.map(|(i, _)| self.excel.book.id(i)).collect()
    }

    pub(super) fn sheets_get(&mut self, kind: &SheetKind, name: &str, args: &Args) -> Res {
        let sheets = self.sheets_of(kind);
        match name {
            "count" => Ok(sheets.len().into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let index = self.plain(index)?;
                if let Value::Array(names) = &index {
                    let mut listed = Vec::new();
                    for name in names.values() {
                        let args = Args::new(vec![name.clone()]);
                        if let Value::Object(sheet) = self.sheets_get(kind, "item", &args)?
                            && let Some(Thing::Sheet(id)) = sheet.as_excel()
                        {
                            listed.push(*id);
                        }
                    }
                    return object(Thing::Sheets(SheetKind::Listed(listed.into())));
                }
                let found = match &index {
                    Value::Text(text) => {
                        let index = self.excel.book.model.sheet_index(text);
                        index
                            .map(|i| self.excel.book.id(i))
                            .filter(|id| sheets.contains(id))
                    }
                    index => usize::try_from(to_long(index)? - 1)
                        .ok()
                        .and_then(|i| sheets.get(i).copied()),
                };
                let Some(found) = found else {
                    let shown = to_text(&index)?;
                    return Err(Fault::with(
                        9,
                        format!("There is no sheet \"{}\".", &*shown),
                    ));
                };
                object(Thing::Sheet(found))
            }
            "add" | "add2" => {
                let [before, after, count, _] = args.bind(["before", "after", "count", "type"])?;
                let count = self.long(&count, 1)?;
                if !(1..=255).contains(&count) {
                    return Err(Fault::new(5));
                }
                let first = self.position(&before, &after)?;
                let mut last = Value::Nothing;
                for position in first..first + count as usize {
                    let name = self.free_name("Sheet");
                    let id = self.excel.book.add_sheet(&name, position)?;
                    self.excel.active = id;
                    last = Object::excel(Thing::Sheet(id));
                }
                Ok(last)
            }
            "select" => match (kind, sheets.first()) {
                (SheetKind::Listed(_), Some(first)) => self.sheet_get(*first, "activate", args),
                _ => Ok(Value::Empty),
            },
            "delete" | "move" | "copy" | "printout" | "printpreview" => {
                // Each one goes right after the given sheet, so the last one has to go first.
                let is_after = matches!(name, "move" | "copy")
                    && args
                        .bind(["before", "after"])
                        .is_ok_and(|[before, _]| before.is_missing());
                let mut sheets = sheets;
                if is_after {
                    sheets.reverse();
                }
                for id in sheets {
                    self.sheet_get(id, name, args)?;
                }
                Ok(Value::Empty)
            }
            "parent" => object(Thing::Workbook),
            _ => no_member(),
        }
    }

    /// Where a sheet goes that is put before or after another one. Without either, it goes before
    /// the active sheet.
    fn position(&mut self, before: &Value, after: &Value) -> Res<usize> {
        let (value, step) = match (before, after) {
            (Value::Missing, Value::Missing) => return self.excel.book.index(self.excel.active),
            (Value::Missing, after) => (after, 1),
            (before, _) => (before, 0),
        };
        match value {
            Value::Object(o) => match o.as_excel() {
                Some(Thing::Sheet(id)) => Ok(self.excel.book.index(*id)? + step),
                _ => Err(Fault::new(13)),
            },
            _ => Err(Fault::new(13)),
        }
    }

    /// A name for a new sheet that no sheet has.
    fn free_name(&self, base: &str) -> String {
        let model = &self.excel.book.model;
        let mut number = 1;
        loop {
            let name = format!("{base}{number}");
            if model.sheet_index(&name).is_none() {
                return name;
            }
            number += 1;
        }
    }

    pub(super) fn sheet_get(&mut self, id: u32, name: &str, args: &Args) -> Res {
        let index = self.excel.book.index(id)?;
        let all = Area::new((0, 0), (MAX_ROWS - 1, MAX_COLS - 1));
        match name {
            "name" => Ok(self.excel.book.model.sheets[index].name.as_str().into()),
            "codename" => Ok(self
                .excel
                .sheet_modules
                .get(&id)
                .cloned()
                .unwrap_or_default()
                .into()),
            "index" => Ok((index + 1).into()),
            "type" => Ok(Value::Long(-4167)),
            "parent" => object(Thing::Workbook),
            "visible" => Ok(Value::Long(
                match self.excel.book.model.sheets[index].visibility {
                    Visibility::Visible => -1,
                    Visibility::Hidden => 0,
                    Visibility::VeryHidden => 2,
                },
            )),
            "range" => {
                let [first, last] = args.bind(["cell1", "cell2"])?;
                self.range_between(id, &first, &last)
            }
            "cells" => {
                if args.is_empty() {
                    return Ok(self.excel.cells(id, all));
                }
                let whole = self.excel.new_range(id, vec![all], By::Cells);
                self.range_get(&whole, "item", args)
            }
            "rows" | "columns" => {
                let whole = self.excel.new_range(id, vec![all], By::Cells);
                self.range_get(&whole, name, args)
            }
            "usedrange" => {
                let used = self.excel.book.model.sheets[index].stored_area();
                Ok(self.excel.cells(id, used.unwrap_or(Area::cell(0, 0))))
            }
            "activate" | "select" => {
                args.all();
                if self.excel.book.model.sheets[index].visibility != Visibility::Visible {
                    return Err(Fault::excel("A hidden sheet cannot be selected."));
                }
                self.excel.active = id;
                Ok(Value::Empty)
            }
            "calculate" => {
                self.excel.book.calculate();
                Ok(Value::Empty)
            }
            "delete" => {
                self.before_delete(id)?;
                self.excel.book.delete_sheet(id)?;
                if self.excel.active == id {
                    let next = index.min(self.excel.book.model.sheets.len() - 1);
                    self.excel.active = self.excel.book.id(next);
                }
                Ok(Value::Bool(true))
            }
            "move" => {
                let [before, after] = args.bind(["before", "after"])?;
                if before.is_missing() && after.is_missing() {
                    return self.refuse("make other workbooks (Worksheet.Move without a place)");
                }
                let mut position = self.position(&before, &after)?;
                // The sheet leaves a gap where it was.
                if position > index {
                    position -= 1;
                }
                self.excel.book.move_sheet(id, position)?;
                self.excel.active = id;
                Ok(Value::Empty)
            }
            "copy" => {
                let [before, after] = args.bind(["before", "after"])?;
                if before.is_missing() && after.is_missing() {
                    return self.refuse("make other workbooks (Worksheet.Copy without a place)");
                }
                let position = self.position(&before, &after)?;
                self.copy_sheet(id, position)?;
                Ok(Value::Empty)
            }
            "protect" | "unprotect" => {
                args.all();
                self.excel.note(PROTECTION);
                Ok(Value::Empty)
            }
            "protectcontents" | "protectdrawingobjects" | "protectscenarios" => {
                Ok(Value::Bool(false))
            }
            "tab" => object(Thing::Tab(id)),
            "names" => self.workbook_get(name, args),
            "listobjects" if args.is_empty() => object(Thing::Tables(id)),
            "listobjects" => self.tables_get(id, "item", args),
            "chartobjects" if args.is_empty() => object(Thing::Drawings(id, true)),
            "chartobjects" => self.drawings_get(id, true, "item", args),
            "pivottables" => object(Thing::Pivot(PivotThing::Tables(id))),
            "pivottablewizard" => self.pivot_wizard(args),
            "shapes" if args.is_empty() => object(Thing::Drawings(id, false)),
            "shapes" => self.drawings_get(id, false, "item", args),
            "hyperlinks" => object(Thing::Links(id, None)),
            "outline" => object(Thing::Outline(id)),
            "sort" => object(Thing::Sort(id, None)),
            "pagesetup" => object(Thing::Page(id)),
            "autofilter" => Ok(match self.excel.book.model.sheets[index].auto_filter {
                Some(_) => Object::excel(Thing::Filter(FilterThing::Whole(FilterOf {
                    sheet: id,
                    table: None,
                }))),
                None => Value::Nothing,
            }),
            "autofiltermode" => Ok(self.excel.book.model.sheets[index]
                .auto_filter
                .is_some()
                .into()),
            "filtermode" => Ok(self.is_filter_on(id)?.into()),
            "showalldata" => {
                self.clear_filter(id)?;
                Ok(Value::Empty)
            }
            "paste" => {
                let [target, _] = args.bind(["destination", "link"])?;
                let target = match &target {
                    Value::Object(o) => match o.as_excel() {
                        Some(Thing::Range(range)) => range.clone(),
                        _ => return Err(Fault::new(13)),
                    },
                    _ => self.excel.selection(),
                };
                self.paste(&target)?;
                Ok(Value::Empty)
            }
            "evaluate" => {
                let [text] = args.bind(["name"])?;
                let text = self.text(&text)?;
                let active = std::mem::replace(&mut self.excel.active, id);
                let result = self.excel_evaluate(&text);
                self.excel.active = active;
                result
            }
            "next" | "previous" => {
                let next = if name == "next" {
                    index + 1
                } else {
                    index.wrapping_sub(1)
                };
                if next >= self.excel.book.model.sheets.len() {
                    return Ok(Value::Nothing);
                }
                object(Thing::Sheet(self.excel.book.id(next)))
            }
            "standardwidth" => {
                let width = self.excel.book.model.sheets[index].default_col_width;
                Ok(width.unwrap_or(8.43).into())
            }
            "comments" => self.refuse("list comments (Worksheet.Comments)"),
            "oleobjects" => self.refuse("use controls and embedded files (Worksheet.OLEObjects)"),
            "saveas" | "exportasfixedformat" => {
                self.refuse(&format!("write other files (Worksheet.{name})"))
            }
            "printout" | "printpreview" => self.refuse("print (Worksheet.PrintOut)"),
            "querytables" => self.refuse("load data from outside (Worksheet.QueryTables)"),
            _ => no_member(),
        }
    }

    pub(super) fn sheet_put(&mut self, id: u32, name: &str, value: Value) -> Res<()> {
        let index = self.excel.book.index(id)?;
        let sheet = self.excel.book.model.sheets[index].name.clone();
        match name {
            "name" => {
                let new = self.text(&value)?;
                if new == sheet {
                    return Ok(());
                }
                self.excel
                    .book
                    .apply(json!({"op": "rename_sheet", "sheet": sheet, "name": new}))
            }
            "visible" => {
                let is_shown = match self.plain(value)? {
                    Value::Bool(shown) => shown,
                    value => to_long(&value)? == -1,
                };
                self.excel
                    .book
                    .apply(json!({"op": "sheet_view", "sheet": sheet, "hidden": !is_shown}))?;
                if !is_shown && self.excel.active == id {
                    let sheets = self.excel.book.model.sheets.iter();
                    if let Some(next) = sheets
                        .clone()
                        .position(|s| s.visibility == Visibility::Visible)
                    {
                        self.excel.active = self.excel.book.id(next);
                    }
                }
                Ok(())
            }
            "autofiltermode" => {
                // It can only be turned off this way.
                if !self.truth(&value, false)?
                    && self.excel.book.model.sheets[index].auto_filter.is_some()
                {
                    self.clear_filter(id)?;
                    return self
                        .excel
                        .book
                        .apply(json!({"op": "auto_filter", "sheet": sheet, "remove": true}));
                }
                Ok(())
            }
            "displaypagebreaks" | "enableselection" | "enablecalculation" | "enableautofilter"
            | "enableoutlining" | "scrollarea" => Ok(()),
            _ => no_member(),
        }
    }

    pub(super) fn tab_get(&mut self, id: u32, name: &str) -> Res {
        let color = self.excel.book.sheet(id)?.tab_color;
        match name {
            "color" => Ok(color.map_or(Value::Bool(false), color_number)),
            _ => no_member(),
        }
    }

    pub(super) fn tab_put(&mut self, id: u32, name: &str, value: Value) -> Res<()> {
        let sheet = self.excel.book.sheet(id)?.name.clone();
        let value = self.plain(value)?;
        let color = match name {
            "color" if matches!(value, Value::Bool(false)) => "none".to_owned(),
            "color" => color_text(&value)?,
            "colorindex" => super::looks::indexed(to_long(&value)?)?,
            _ => return no_member(),
        };
        self.excel
            .book
            .apply(json!({"op": "sheet_view", "sheet": sheet, "tab_color": color}))
    }

    /// Copies a sheet: its cells with their looks, the sizes of rows and columns, and what stays
    /// in place when scrolling.
    fn copy_sheet(&mut self, id: u32, position: usize) -> Res<()> {
        let source = self.excel.book.sheet(id)?.clone();
        let mut number = 2;
        let name = loop {
            let end = format!(" ({number})");
            let room = 31 - end.chars().count();
            let name: String = source.name.chars().take(room).chain(end.chars()).collect();
            if self.excel.book.model.sheet_index(&name).is_none() {
                break name;
            }
            number += 1;
        };
        let new = self.excel.book.add_sheet(&name, position)?;
        if let Some(area) = source.stored_area() {
            self.excel.book.copy((id, area), (new, area), "all")?;
        }
        for span in source
            .columns
            .iter()
            .filter(|c| c.width.is_some() || c.hidden)
        {
            self.excel
                .book
                .columns(new, span.first, span.last, span.width, Some(span.hidden))?;
        }
        for (row, data) in source
            .rows
            .iter()
            .filter(|r| r.1.custom_height || r.1.hidden)
        {
            let height = data.height.filter(|_| data.custom_height).map(f64::from);
            self.excel
                .book
                .rows(new, row, row, height, Some(data.hidden))?;
        }
        if source.freeze != (0, 0) {
            let (rows, columns) = source.freeze;
            self.excel
                .book
                .apply(json!({"op": "freeze", "sheet": name, "rows": rows, "columns": columns}))?;
        }
        if source.hide_gridlines {
            self.excel
                .book
                .apply(json!({"op": "sheet_view", "sheet": name, "gridlines": false}))?;
        }
        if !source.drawings.is_empty() || !source.tables.is_empty() {
            self.excel
                .note("A copied sheet has no charts, pictures, and tables of the original.");
        }
        self.excel.active = new;
        Ok(())
    }

    pub(super) fn names_get(&mut self, name: &str, args: &Args) -> Res {
        let shown = |n: &&crate::sheets::model::DefinedName| !n.name.starts_with("_xlnm");
        match name {
            "count" => Ok(self
                .excel
                .book
                .model
                .names
                .iter()
                .filter(shown)
                .count()
                .into()),
            "" | "item" => {
                let [index, _, _] = args.bind(["index", "indexlocal", "refersto"])?;
                let index = self.plain(index)?;
                let mut names = self.excel.book.model.names.iter().filter(shown);
                let found = match &index {
                    Value::Text(text) => names.find(|n| n.name.eq_ignore_ascii_case(text)),
                    index => {
                        let at = usize::try_from(to_long(index)? - 1).map_err(|_| Fault::new(9))?;
                        names.nth(at)
                    }
                };
                let found = found.ok_or_else(|| Fault::excel("There is no such name."))?;
                object(Thing::Name(found.name.clone()))
            }
            "add" => {
                let [name, refers, _, _, _, _, _, _, _, r1c1] = args.bind([
                    "name",
                    "refersto",
                    "visible",
                    "macrotype",
                    "shortcutkey",
                    "category",
                    "namelocal",
                    "referstolocal",
                    "categorylocal",
                    "referstor1c1",
                ])?;
                let name = self.text(&name)?;
                let formula = if r1c1.is_missing() {
                    self.name_formula(&refers)?
                } else {
                    let text = self.text(&r1c1)?;
                    format!(
                        "={}",
                        super::super::r1c1::to_a1(text.trim_start_matches('='), 0, 0)
                    )
                };
                self.define_name(&name, &formula)?;
                object(Thing::Name(name))
            }
            _ => no_member(),
        }
    }

    /// What a name stands for, as a formula.
    fn name_formula(&mut self, value: &Value) -> Res<String> {
        if let Value::Object(o) = value
            && let Some(Thing::Range(range)) = o.as_excel()
        {
            let range = range.clone();
            return self.full_address(&range).map(|a| format!("={a}"));
        }
        let text = self.text(value)?;
        // Without an equals sign it is a text or a number.
        if text.starts_with('=') {
            return Ok(text);
        }
        Ok(match super::super::convert::parse_number(&text) {
            Some(_) => format!("={text}"),
            None => format!("=\"{}\"", text.replace('"', "\"\"")),
        })
    }

    pub(super) fn full_address(&mut self, range: &Range) -> Res<String> {
        let sheet = quote_sheet(&self.excel.book.sheet(range.sheet)?.name);
        let areas = range.all()?;
        let parts = areas
            .iter()
            .map(|a| format!("{sheet}!{}", super::range::address(*a, true, true)));
        Ok(parts.collect::<Vec<_>>().join(","))
    }

    pub(super) fn define_name(&mut self, name: &str, formula: &str) -> Res<()> {
        if name.contains('!') {
            return Err(Fault::excel(
                "Names that belong to one sheet cannot be made here.",
            ));
        }
        // A reference without a sheet is to the active one.
        let text = formula.trim_start_matches('=');
        let formula = match Area::parse(text) {
            Some(area) => {
                let range = self
                    .excel
                    .new_range(self.excel.active, vec![area], By::Cells);
                format!("={}", self.full_address(&range)?)
            }
            None => formula.to_owned(),
        };
        self.excel
            .book
            .apply(json!({"op": "define_name", "name": name, "refers_to": formula}))
    }

    fn defined(&self, name: &str) -> Res<crate::sheets::model::DefinedName> {
        let found = self
            .excel
            .book
            .model
            .names
            .iter()
            .find(|n| n.name.eq_ignore_ascii_case(name));
        found
            .cloned()
            .ok_or_else(|| Fault::with(424, format!("The name \"{name}\" was deleted.")))
    }

    pub(super) fn name_get(&mut self, defined: &str, name: &str) -> Res {
        let found = self.defined(defined)?;
        match name {
            "name" | "namelocal" => Ok(found.name.into()),
            "" | "refersto" | "referstolocal" | "value" => Ok(format!("={}", found.formula).into()),
            "referstor1c1" => {
                Ok(format!("={}", super::super::r1c1::from_a1(&found.formula, 0, 0)).into())
            }
            "referstorange" => self.sheet_range(self.excel.active, &found.name),
            "visible" => Ok(Value::Bool(!found.hidden)),
            "parent" => object(Thing::Workbook),
            "delete" => {
                self.excel
                    .book
                    .apply(json!({"op": "delete_name", "name": found.name}))?;
                Ok(Value::Empty)
            }
            _ => no_member(),
        }
    }

    pub(super) fn name_put(&mut self, defined: &str, name: &str, value: Value) -> Res<()> {
        match name {
            "" | "refersto" | "value" | "referstolocal" => {
                let formula = self.name_formula(&value)?;
                self.define_name(defined, &formula)
            }
            "comment" => Ok(()),
            _ => no_member(),
        }
    }

    pub(super) fn links_get(
        &mut self,
        sheet: u32,
        range: Option<&Range>,
        name: &str,
        args: &Args,
    ) -> Res {
        let areas = match range {
            Some(range) => range.all()?,
            None => vec![Area::new((0, 0), (MAX_ROWS - 1, MAX_COLS - 1))],
        };
        match name {
            "count" => {
                let links = &self.excel.book.sheet(sheet)?.links;
                let count = links
                    .iter()
                    .filter(|l| areas.iter().any(|a| a.intersect(l.0).is_some()))
                    .count();
                Ok(count.into())
            }
            "add" => {
                let [anchor, address, part, _, text] = args.bind([
                    "anchor",
                    "address",
                    "subaddress",
                    "screentip",
                    "texttodisplay",
                ])?;
                let Value::Object(anchor) = &anchor else {
                    return Err(Fault::new(13));
                };
                let Some(Thing::Range(anchor)) = anchor.as_excel() else {
                    return Err(Fault::excel("Only cells can get a link here."));
                };
                let mut target = self.text(&address)?;
                if !part.is_missing() {
                    let part = self.text(&part)?;
                    target = format!("{target}#{part}");
                }
                let range = self.excel.book.name(anchor.sheet, anchor.first()?)?;
                let mut op = json!({"op": "link", "range": range, "address": target});
                if !text.is_missing() {
                    op["text"] = self.text(&text)?.into();
                }
                self.excel.book.apply(op)?;
                Ok(Value::Empty)
            }
            "delete" => {
                let used = self.excel.book.sheet(sheet)?.links.clone();
                for (area, _) in used {
                    if areas.iter().any(|a| a.intersect(area).is_some()) {
                        let range = self.excel.book.name(sheet, area)?;
                        self.excel
                            .book
                            .apply(json!({"op": "link", "range": range, "address": null}))?;
                    }
                }
                Ok(Value::Empty)
            }
            _ => no_member(),
        }
    }

    /// `Range("A1")`, `Range("A1", "B5")`, or `Range(Cells(1, 1), Cells(5, 2))`.
    pub(super) fn range_between(&mut self, sheet: u32, first: &Value, last: &Value) -> Res {
        let first = self.range_of(sheet, first)?;
        if last.is_missing() {
            return object(Thing::Range(first));
        }
        let last = self.range_of(first.sheet, last)?;
        if first.sheet != last.sheet || first.sheet != sheet {
            return Err(Fault::excel(
                "The cells are on another sheet than the range.",
            ));
        }
        let area = first.first()?.union(last.first()?);
        Ok(self.excel.cells(sheet, area))
    }

    fn range_of(&mut self, sheet: u32, value: &Value) -> Res<Range> {
        let found = match value {
            Value::Object(o) if matches!(o.as_excel(), Some(Thing::Range(_))) => value.clone(),
            value => {
                let text = self.text(value)?;
                self.sheet_range(sheet, &text)?
            }
        };
        match &found {
            Value::Object(o) => match o.as_excel() {
                Some(Thing::Range(range)) => Ok(range.clone()),
                _ => Err(Fault::new(13)),
            },
            _ => Err(Fault::new(13)),
        }
    }

    /// A length in points from a value.
    pub(super) fn points(&mut self, value: &Value) -> Res<f64> {
        let value = self.plain(value.clone())?;
        let points = to_double(&value)?;
        if (0.0..=100_000.0).contains(&points) {
            Ok(points)
        } else {
            Err(Fault::new(5))
        }
    }
}
