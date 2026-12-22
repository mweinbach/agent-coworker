//! The workbook, its sheets, its names, and the links on a sheet.

use serde_json::json;

use super::super::convert::{to_double, to_long, to_text};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::objects::Object;
use super::super::value::Value;
use super::features::Feature;
use super::filters::{FilterOf, FilterThing};
use super::looks::indexed;
use super::pivots::PivotThing;
use super::protect::selection_key;
use super::shapes::Drawn;
use super::{By, Range, SheetKind, Thing, color_number, color_text, no_member, object};
use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS, Visibility};
use crate::sheets::styles::{hex, tint, to_hex};

impl Machine<'_> {
    pub(super) fn workbook_get(&mut self, name: &str, args: &Args) -> Res {
        match name {
            "" | "name" | "fullname" => Ok(self.excel.file_name.as_str().into()),
            "path" => Ok("".into()),
            "codename" => Ok(self.module_name(&self.excel.workbook_module)),
            "sheets" => self.sheet_list(SheetKind::All, args),
            "worksheets" => self.sheet_list(SheetKind::Worksheets, args),
            "charts" => self.sheet_list(SheetKind::Charts, args),
            "activesheet" => object(Thing::Sheet(self.excel.active)),
            "pivotcaches" => object(Thing::Pivot(PivotThing::Caches)),
            "refreshall" => self.refresh_all(),
            "names" => {
                if args.is_empty() {
                    return object(Thing::Names(None));
                }
                self.names_get(None, "item", args)
            }
            "windows" => {
                args.all();
                object(Thing::Window)
            }
            "date1904" => Ok(Value::Bool(self.excel.book.model.date1904)),
            "hasvbproject" | "saved" => Ok(Value::Bool(true)),
            "readonly" | "protectwindows" | "haspassword" | "isaddin" | "multiuserediting" => {
                Ok(Value::Bool(false))
            }
            "protectstructure" => Ok(self.excel.book.model.lock.structure.into()),
            "fileformat" => Ok(Value::Long(52)),
            "styles" if args.is_empty() => object(Thing::Feature(Feature::Styles)),
            "styles" => self.styles_get("item", args),
            "theme" => object(Thing::Feature(Feature::Theme)),
            "colors" => {
                let [index] = args.bind(["index"])?;
                let color = indexed(self.long(&index, 1)?)?;
                Ok(color_number(hex(&color).unwrap_or_default()))
            }
            "tablestyles" => {
                let [index] = args.bind(["index"])?;
                object(Thing::TableStyle(self.text(&index)?))
            }
            "customviews" => self.refuse("keep views of a workbook (Workbook.CustomViews)"),
            "parent" => Ok(Value::Object(self.excel.application())),
            "activate" => Ok(Value::Empty),
            "save" => {
                self.excel
                    .note("The workbook is saved when the macro has finished.");
                Ok(Value::Empty)
            }
            "protect" => self.protect_workbook(args),
            "unprotect" => self.unprotect_workbook(args),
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
                let is_custom = name.starts_with("custom");
                match args.is_empty() {
                    true => object(Thing::Feature(Feature::Properties(is_custom))),
                    false => self.properties_get(is_custom, "item", args),
                }
            }
            "title" | "subject" | "keywords" | "comments" => self.property_get(false, name, ""),
            _ => no_member(),
        }
    }

    pub(super) fn workbook_put(&mut self, name: &str, value: Value) -> Res<()> {
        match name {
            "saved"
            | "checkcompatibility"
            | "updatelinks"
            | "forcefullcalculation"
            | "savelinkvalues"
            | "removepersonalinformation"
            | "showpivottablefieldlist" => Ok(()),
            "title" | "subject" | "keywords" | "comments" => {
                self.property_put(false, name, "", value)
            }
            "colors" | "precisionasdisplayed" | "date1904" => Err(Fault::with(
                438,
                format!("Workbook.{name} cannot be changed here."),
            )),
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
            "add" | "add2" if *kind == SheetKind::Charts => {
                let [before, after, _, _] =
                    args.bind(["before", "after", "count", "newlayout"])?;
                let position = self.position(&before, &after)?;
                self.add_chart_sheet(position)
            }
            "add" | "add2" => {
                let [before, after, count, kind] =
                    args.bind(["before", "after", "count", "type"])?;
                let count = self.long(&count, 1)?;
                match self.plain(kind)? {
                    Value::Missing => {}
                    Value::Text(_) => {
                        return self.refuse("use other files (Sheets.Add with a template)");
                    }
                    kind if to_long(&kind)? == -4167 => {}
                    _ => {
                        return Err(Fault::excel(
                            "Only sheets with cells can be added. Add a chart with Shapes.AddChart2.",
                        ));
                    }
                }
                if !(1..=255).contains(&count) {
                    return Err(Fault::new(5));
                }
                let first = self.position(&before, &after)?;
                let mut last = Value::Nothing;
                for position in first..first + count as usize {
                    let name = self.free_name("Sheet");
                    let id = self.excel.book.add_sheet(&name, position)?;
                    self.show_sheet(id);
                    last = Object::excel(Thing::Sheet(id));
                }
                Ok(last)
            }
            "select" => match (kind, sheets.first()) {
                (_, Some(first)) => {
                    let first = *first;
                    for id in &sheets {
                        self.sheet_get(*id, "activate", args)?;
                    }
                    self.show_sheet(first);
                    self.excel.chosen_sheets = sheets;
                    Ok(Value::Empty)
                }
                _ => Ok(Value::Empty),
            },
            "fillacrosssheets" => self.fill_sheets(&sheets, args),
            // The macro recorder writes page breaks this way.
            "hpagebreaks" | "vpagebreaks" => match sheets.first() {
                Some(first) => self.sheet_get(*first, name, args),
                None => Err(Fault::new(9)),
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
    pub(super) fn free_name(&self, base: &str) -> String {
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
            "codename" => {
                let own = self.excel.sheet_modules.get(&id);
                Ok(self.module_name(own.map_or("", String::as_str)))
            }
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
                let replaces = match name {
                    "select" => {
                        let [replace] = args.bind(["replace"])?;
                        self.truth(&replace, true)?
                    }
                    _ => true,
                };
                if self.excel.book.model.sheets[index].visibility != Visibility::Visible {
                    return Err(Fault::excel("A hidden sheet cannot be selected."));
                }
                // Sheets that are selected together stay so when another of them comes to the front.
                let stays = name == "activate" && self.excel.chosen_sheets.contains(&id);
                if stays {
                    self.excel.active = id;
                    self.excel.shapes.chosen = None;
                } else if replaces {
                    self.show_sheet(id);
                } else {
                    for id in [self.excel.active, id] {
                        if !self.excel.chosen_sheets.contains(&id) {
                            self.excel.chosen_sheets.push(id);
                        }
                    }
                }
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
                self.show_sheet(id);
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
            "protect" => self.protect_sheet(id, args),
            "unprotect" => self.unprotect_sheet(id, args),
            "protectcontents" | "protectdrawingobjects" | "protectscenarios" | "protectionmode" => {
                self.protection_get(id, name)
            }
            "protection" => object(Thing::Feature(Feature::Protection(id))),
            "enableselection" => {
                let own = self.excel.settings.get(&selection_key(id)).cloned();
                Ok(own.unwrap_or(Value::Long(0)))
            }
            "tab" => object(Thing::Tab(id)),
            "names" if args.is_empty() => object(Thing::Names(Some(id))),
            "names" => self.names_get(Some(id), "item", args),
            "hpagebreaks" | "vpagebreaks" => {
                let is_row = name.starts_with('h');
                match args.is_empty() {
                    true => object(Thing::Feature(Feature::Breaks(id, is_row))),
                    false => self.breaks_get(id, is_row, "item", args),
                }
            }
            "resetallpagebreaks" => {
                self.reset_breaks(id)?;
                Ok(Value::Empty)
            }
            "displaypagebreaks" | "enableformatconditionscalculation" | "enablecalculation" => {
                Ok(Value::Bool(name != "displaypagebreaks"))
            }
            "scrollarea" => {
                let own = self
                    .excel
                    .settings
                    .get(&format!("scrollarea {id}"))
                    .cloned();
                Ok(own.unwrap_or_else(|| "".into()))
            }
            "setbackgroundpicture" => {
                self.refuse("use other files (Worksheet.SetBackgroundPicture)")
            }
            "listobjects" if args.is_empty() => object(Thing::Tables(id)),
            "listobjects" => self.tables_get(id, "item", args),
            "chartobjects" if args.is_empty() => object(Thing::Drawings(id, true)),
            "chartobjects" => self.drawings_get(id, true, "item", args),
            "pivottables" => object(Thing::Pivot(PivotThing::Tables(id))),
            "pivottablewizard" => self.pivot_wizard(args),
            "shapes" if args.is_empty() => object(Thing::Drawings(id, false)),
            "shapes" => self.shapes_get(id, "item", args),
            "hyperlinks" if args.is_empty() => object(Thing::Links(id, None)),
            "hyperlinks" => self.links_get(id, None, "item", args),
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
                if target.is_missing() && self.paste_shape(id)? {
                    return Ok(Value::Empty);
                }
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
            "standardheight" => {
                let height = self.excel.book.model.sheets[index].default_row_height;
                Ok(f64::from(height.unwrap_or(15.0)).into())
            }
            "comments" | "commentsthreaded" => {
                let is_talks = name != "comments";
                match (args.is_empty(), is_talks) {
                    (true, true) => object(Thing::Feature(Feature::Talks(id))),
                    (true, false) => object(Thing::Feature(Feature::Notes(id))),
                    (false, true) => self.talks_get(id, "item", args),
                    (false, false) => self.notes_get(id, "item", args),
                }
            }
            "oleobjects" => self.refuse("use controls and embedded files (Worksheet.OLEObjects)"),
            "saveas" | "exportasfixedformat" => {
                self.refuse(&format!("write other files (Worksheet.{name})"))
            }
            "printout" | "printpreview" => self.refuse("print (Worksheet.PrintOut)"),
            "querytables" => self.refuse("load data from outside (Worksheet.QueryTables)"),
            "checkboxes" | "optionbuttons" | "dropdowns" | "listboxes" | "spinners"
            | "scrollbars" | "groupboxes" | "labels" | "editboxes" => Err(Fault::with(
                438,
                "Of the form controls, macros can only use buttons here (Worksheet.Buttons).",
            )),
            _ => match Drawn::named(name) {
                Some(kind) if args.is_empty() => object(Thing::Feature(Feature::Drawn(id, kind))),
                Some(kind) => self.drawn_get(id, kind, "item", args),
                None => no_member(),
            },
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
                let state = match self.plain(value)? {
                    Value::Bool(shown) => -i32::from(shown),
                    value => to_long(&value)?,
                };
                // Anything else is hidden so that only a macro can show it again.
                let is_shown = state == -1;
                let mut op = json!({"op": "sheet_view", "sheet": sheet, "hidden": !is_shown});
                if state == 2 {
                    op["very_hidden"] = true.into();
                }
                self.excel.book.apply(op)?;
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
            "enableselection" => {
                let value = self.plain(value)?;
                self.excel.settings.insert(selection_key(id), value);
                Ok(())
            }
            "scrollarea" => {
                let value = self.plain(value)?;
                self.excel
                    .settings
                    .insert(format!("scrollarea {id}"), value);
                self.excel
                    .note("A sheet can be scrolled everywhere, whatever its ScrollArea is.");
                Ok(())
            }
            "displaypagebreaks"
            | "enablecalculation"
            | "enableautofilter"
            | "enableoutlining"
            | "enableformatconditionscalculation"
            | "enablepivottable" => Ok(()),
            _ => no_member(),
        }
    }

    pub(super) fn tab_get(&mut self, id: u32, name: &str) -> Res {
        let color = self.excel.book.sheet(id)?.tab_color;
        match name {
            "color" => Ok(color.map_or(Value::Bool(false), color_number)),
            "colorindex" => Ok(super::looks::index_of(color, -4142)),
            "tintandshade" => Ok(Value::Double(0.0)),
            _ => no_member(),
        }
    }

    pub(super) fn tab_put(&mut self, id: u32, name: &str, value: Value) -> Res<()> {
        let sheet = self.excel.book.sheet(id)?.name.clone();
        let value = self.plain(value)?;
        let color = match name {
            "color" if matches!(value, Value::Bool(false)) => "none".to_owned(),
            "color" => color_text(&value)?,
            "colorindex" => indexed(to_long(&value)?)?,
            "themecolor" => self.theme_color(&value)?,
            "tintandshade" => {
                let amount = to_double(&value)?;
                match self.excel.book.sheet(id)?.tab_color {
                    Some(color) if amount != 0.0 => to_hex(tint(color, amount)),
                    _ => return Ok(()),
                }
            }
            _ => return no_member(),
        };
        self.excel
            .book
            .apply(json!({"op": "sheet_view", "sheet": sheet, "tab_color": color}))
    }

    /// Copies a sheet with everything on it.
    fn copy_sheet(&mut self, id: u32, position: usize) -> Res<()> {
        let source = self.excel.book.sheet(id)?.name.clone();
        let mut number = 2;
        let name = loop {
            let end = format!(" ({number})");
            let room = 31 - end.chars().count();
            let name: String = source.chars().take(room).chain(end.chars()).collect();
            if self.excel.book.model.sheet_index(&name).is_none() {
                break name;
            }
            number += 1;
        };
        let new = self.excel.book.copy_sheet(id, &name, position)?;
        self.show_sheet(new);
        Ok(())
    }

    /// The name of a module as people see it, from the one in lower case.
    fn module_name(&self, lower: &str) -> Value {
        let known = self.modules.iter().find(|m| *m.name.lower == *lower);
        known.map_or("", |m| &*m.name.shown).into()
    }

    /// Makes a sheet the active one, and the only one that is selected.
    pub(super) fn show_sheet(&mut self, id: u32) {
        self.excel.active = id;
        self.excel.shapes.chosen = None;
        self.excel.active_chart = None;
        self.excel.chosen_sheets = vec![id];
    }

    /// Sheets.FillAcrossSheets: puts the cells of one sheet on the others as well.
    fn fill_sheets(&mut self, sheets: &[u32], args: &Args) -> Res {
        let [range, what] = args.bind(["range", "type"])?;
        let range = self.range_argument(&range)?;
        let what = match self.long(&what, -4104)? {
            -4104 => "all",
            2 => "contents",
            -4122 => "formats",
            _ => return Err(Fault::new(5)),
        };
        for id in sheets.iter().filter(|id| **id != range.sheet) {
            for area in range.all()? {
                self.excel
                    .book
                    .copy((range.sheet, area), (*id, area), what)?;
            }
        }
        Ok(Value::Empty)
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
