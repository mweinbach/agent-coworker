//! Application, its windows, and the functions that build ranges.

use std::time::{Duration, Instant};

use super::super::dates;
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::functions::short;
use super::super::host::Question;
use super::super::lexer::Name;
use super::super::machine::Machine;
use super::super::value::Value;
use super::{By, SheetKind, Thing, no_member, object};
use crate::sheets::formula::is_supported;
use crate::sheets::model::Area;

/// Members of Application that would reach outside of the workbook.
const REFUSED: [(&str, &str); 22] = [
    ("quit", "close the app (Application.Quit)"),
    ("sendkeys", "press keys (Application.SendKeys)"),
    (
        "getopenfilename",
        "choose files (Application.GetOpenFilename)",
    ),
    (
        "getsaveasfilename",
        "choose files (Application.GetSaveAsFilename)",
    ),
    ("filedialog", "choose files (Application.FileDialog)"),
    ("findfile", "choose files (Application.FindFile)"),
    (
        "executeexcel4macro",
        "run old macros (Application.ExecuteExcel4Macro)",
    ),
    ("dialogs", "open the dialogs of Excel (Application.Dialogs)"),
    (
        "commandbars",
        "change the menus of Excel (Application.CommandBars)",
    ),
    ("vbe", "change macros (Application.VBE)"),
    ("addins", "use add-ins (Application.AddIns)"),
    ("addins2", "use add-ins (Application.AddIns2)"),
    ("comaddins", "use add-ins (Application.COMAddIns)"),
    ("registerxll", "load libraries (Application.RegisterXLL)"),
    (
        "ddeinitiate",
        "talk to other programs (Application.DDEInitiate)",
    ),
    (
        "activatemicrosoftapp",
        "start programs (Application.ActivateMicrosoftApp)",
    ),
    (
        "username",
        "read who uses the computer (Application.UserName)",
    ),
    (
        "organizationname",
        "read who uses the computer (Application.OrganizationName)",
    ),
    (
        "operatingsystem",
        "read the settings of the computer (Application.OperatingSystem)",
    ),
    (
        "defaultfilepath",
        "use folders (Application.DefaultFilePath)",
    ),
    ("path", "use folders (Application.Path)"),
    ("speech", "speak (Application.Speech)"),
];

/// Settings that a macro can change and read again. They have no effect here.
const SETTINGS: [(&str, Setting); 24] = [
    ("screenupdating", Setting::Bool(true)),
    ("enableevents", Setting::Bool(true)),
    ("displayalerts", Setting::Bool(true)),
    ("displaystatusbar", Setting::Bool(true)),
    ("displayformulabar", Setting::Bool(true)),
    ("displayfullscreen", Setting::Bool(false)),
    ("displaycommentindicator", Setting::Long(-1)),
    ("displaypagebreaks", Setting::Bool(false)),
    ("asktoupdatelinks", Setting::Bool(true)),
    ("interactive", Setting::Bool(true)),
    ("enableanimations", Setting::Bool(true)),
    ("enablecancelkey", Setting::Long(1)),
    ("printcommunication", Setting::Bool(true)),
    ("visible", Setting::Bool(true)),
    ("calculatebeforesave", Setting::Bool(true)),
    ("iteration", Setting::Bool(false)),
    ("maxiterations", Setting::Long(100)),
    ("maxchange", Setting::Double(0.001)),
    ("calculation", Setting::Long(-4105)),
    ("cursor", Setting::Long(-4143)),
    ("referencestyle", Setting::Long(1)),
    ("windowstate", Setting::Long(-4143)),
    ("statusbar", Setting::Bool(false)),
    ("caption", Setting::Bool(false)),
];

#[derive(Clone, Copy)]
enum Setting {
    Bool(bool),
    Long(i32),
    Double(f64),
}

impl Machine<'_> {
    pub(super) fn application_get(&mut self, name: &str, args: &Args) -> Res {
        if let Some((_, what)) = REFUSED.iter().find(|r| r.0 == name) {
            return self.refuse(what);
        }
        if let Some((_, first)) = SETTINGS.iter().find(|s| s.0 == name) {
            return Ok(self
                .excel
                .settings
                .get(name)
                .cloned()
                .unwrap_or(match first {
                    Setting::Bool(v) => Value::Bool(*v),
                    Setting::Long(v) => Value::Long(*v),
                    Setting::Double(v) => Value::Double(*v),
                }));
        }
        let active = self.excel.active;
        match name {
            "" | "name" => Ok("Microsoft Excel".into()),
            "version" => Ok("16.0".into()),
            "build" => Ok(Value::Long(0)),
            "pathseparator" => Ok("/".into()),
            "decimalseparator" => Ok(".".into()),
            "thousandsseparator" => Ok(",".into()),
            "activeworkbook" | "thisworkbook" => object(Thing::Workbook),
            "workbooks" => object(Thing::Workbooks),
            "activesheet" => object(Thing::Sheet(active)),
            "activechart" => match &self.excel.active_chart {
                Some(chart) => object(chart.clone()),
                None => Ok(Value::Nothing),
            },
            "customlistcount"
            | "addcustomlist"
            | "deletecustomlist"
            | "getcustomlistcontents"
            | "getcustomlistnum" => self.custom_lists(name, args),
            "inchestopoints" | "centimeterstopoints" => {
                let [length] = args.bind([if name == "inchestopoints" {
                    "inches"
                } else {
                    "centimeters"
                }])?;
                let factor = if name == "inchestopoints" {
                    72.0
                } else {
                    72.0 / 2.54
                };
                Ok(Value::Double(self.number(&length)? * factor))
            }
            "activewindow" => object(Thing::Window),
            "windows" => {
                args.all();
                object(Thing::Window)
            }
            "worksheets" | "sheets" | "charts" | "names" => self.workbook_get(name, args),
            "range" | "cells" | "rows" | "columns" => self.sheet_get(active, name, args),
            "selection" => {
                let selection = self.excel.selection();
                object(Thing::Range(selection))
            }
            "activecell" => {
                let first = self.excel.selection().first()?;
                Ok(self.excel.cells(active, Area::cell(first.top, first.left)))
            }
            "worksheetfunction" => object(Thing::WorksheetFunction),
            "cutcopymode" => Ok(match &self.excel.clipboard {
                None => Value::Bool(false),
                Some((_, is_cut)) => Value::Long(if *is_cut { 2 } else { 1 }),
            }),
            "union" => self.union(args),
            "intersect" => self.intersect(args),
            "evaluate" => {
                let [text] = args.bind(["name"])?;
                let text = self.text(&text)?;
                self.excel_evaluate(&text)
            }
            "calculate" | "calculatefull" | "calculatefullrebuild" => {
                self.excel.book.calculate();
                Ok(Value::Empty)
            }
            "volatile" => {
                args.all();
                Ok(Value::Empty)
            }
            "wait" => {
                let [until] = args.bind(["time"])?;
                self.pause(&until)
            }
            "goto" => {
                let [place, _] = args.bind(["reference", "scroll"])?;
                let Value::Object(target) = &place else {
                    return Err(Fault::excel("Application.Goto needs a range here."));
                };
                match target.as_excel() {
                    Some(Thing::Range(range)) => self.select(&range.clone()),
                    _ => Err(Fault::new(13)),
                }
            }
            "inputbox" => self.ask_for_input(args),
            "ontime" => self.on_time(args),
            "onkey" => self.on_key(args),
            "run" => {
                let mut values = args.all().iter().cloned();
                let name = values.next().ok_or_else(|| Fault::new(449))?;
                let name = self.text(&name)?;
                self.run_named(&name, values.collect())
            }
            "convertformula" => {
                let [formula, from, to, _, relative] = args.bind([
                    "formula",
                    "fromreferencestyle",
                    "toreferencestyle",
                    "toabsolute",
                    "relativeto",
                ])?;
                let formula = self.text(&formula)?;
                let plain = formula.trim_start_matches('=');
                let at = match &relative {
                    Value::Object(o) => match o.as_excel() {
                        Some(Thing::Range(range)) => range.first()?,
                        _ => return Err(Fault::new(13)),
                    },
                    _ => Area::cell(0, 0),
                };
                let converted = match (self.long(&from, 1)?, self.long(&to, 1)?) {
                    (1, -4150) => super::super::r1c1::from_a1(plain, at.top, at.left),
                    (-4150, 1) => super::super::r1c1::to_a1(plain, at.top, at.left),
                    _ => plain.to_owned(),
                };
                Ok(format!("={converted}").into())
            }
            "caller" => Ok(Value::Error(2023)),
            "ismac" => Ok(Value::Bool(false)),
            // Every function of a sheet can also be called here. It gives errors as values.
            _ if is_supported(&name.to_uppercase()) => {
                self.worksheet_function(name, args.all(), false)
            }
            _ => no_member(),
        }
    }

    pub(super) fn application_put(&mut self, name: &str, value: Value) -> Res<()> {
        if name == "cutcopymode" {
            self.excel.clipboard = None;
            return Ok(());
        }
        if SETTINGS.iter().any(|s| s.0 == name) {
            let value = self.plain(value)?;
            self.excel.settings.insert(name.to_owned(), value);
            return Ok(());
        }
        match REFUSED.iter().find(|r| r.0 == name) {
            Some((_, what)) => self.refuse(what),
            None => no_member(),
        }
    }

    /// Waits for a time of the day, as long as the macro may still run.
    fn pause(&mut self, until: &Value) -> Res {
        let until = self.plain(until.clone())?;
        let until = super::super::convert::to_date(&until)?;
        let now = dates::now();
        let until = if until < 1.0 {
            now.floor() + until
        } else {
            until
        };
        let seconds = ((until - now) * 86_400.0).clamp(0.0, 3600.0);
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        while let Some(left) = end
            .checked_duration_since(Instant::now())
            .filter(|l| !l.is_zero())
        {
            self.check()?;
            std::thread::sleep(left.min(Duration::from_millis(50)));
        }
        Ok(Value::Bool(true))
    }

    /// Application.InputBox, which checks what was typed.
    fn ask_for_input(&mut self, args: &Args) -> Res {
        let [prompt, title, default, _, _, _, _, kind] = args.bind([
            "prompt",
            "title",
            "default",
            "left",
            "top",
            "helpfile",
            "helpcontextid",
            "type",
        ])?;
        let kind = self.long(&kind, 2)?;
        let default = match &default {
            Value::Missing => String::new(),
            Value::Object(o) if kind & 8 != 0 => match o.as_excel() {
                Some(Thing::Range(range)) => range.first()?.to_string(),
                _ => String::new(),
            },
            value => self.text(value)?,
        };
        let mut question = Question {
            text: short(&self.text(&prompt)?),
            title: if title.is_missing() {
                "Input".into()
            } else {
                short(&self.text(&title)?)
            },
            default: short(&default),
        };
        let asked = question.text.clone();
        loop {
            let copy = question.clone();
            let Some(answer) = self.wait(|host| host.ask(copy))? else {
                return Ok(Value::Bool(false));
            };
            let answer_text = answer.trim();
            let problem = if kind & 8 != 0 {
                match self.sheet_range(self.excel.active, answer_text.trim_start_matches('=')) {
                    Ok(range) => return Ok(range),
                    Err(_) => "Type cells, such as A1:B5.",
                }
            } else if kind & 2 != 0 || kind == 0 {
                return Ok(answer.into());
            } else if kind & 1 != 0
                && let Some(number) = super::super::convert::parse_number(answer_text)
            {
                return Ok(Value::Double(number));
            } else if kind & 4 != 0 {
                match &*answer_text.to_lowercase() {
                    "true" => return Ok(Value::Bool(true)),
                    "false" => return Ok(Value::Bool(false)),
                    _ => "Type TRUE or FALSE.",
                }
            } else {
                "Type a number."
            };
            question.text = format!("{asked}\n\n{problem}");
            question.default = short(&answer);
        }
    }

    /// Runs a macro by its name, such as `Module1.Update`.
    pub(super) fn run_named(&mut self, name: &str, values: Vec<Value>) -> Res {
        let own = name.rsplit_once('!');
        if let Some((file, _)) = own {
            let file = file.trim_matches('\'');
            if !file.eq_ignore_ascii_case(&self.excel.file_name) {
                return self.refuse("run macros of other workbooks (Application.Run)");
            }
        }
        let name = own.map_or(name, |o| o.1);
        let Some((module, at)) = self.find_macro(name) else {
            return Err(Fault::excel(format!("There is no macro \"{name}\".")));
        };
        let passed = values.into_iter().map(super::super::machine::Passed::Value);
        self.invoke_with(module, at, passed.collect())
    }

    fn ranges(&mut self, args: &Args) -> Res<(u32, Vec<Vec<Area>>)> {
        let mut sheet = None;
        let mut out = Vec::new();
        for value in args.all() {
            let range = match value {
                Value::Object(o) => match o.as_excel() {
                    Some(Thing::Range(range)) => range,
                    _ => return Err(Fault::new(13)),
                },
                Value::Missing => continue,
                _ => return Err(Fault::new(5)),
            };
            if *sheet.get_or_insert(range.sheet) != range.sheet {
                return Err(Fault::excel("The ranges are on different sheets."));
            }
            out.push(range.all()?);
        }
        let sheet = sheet.ok_or_else(|| Fault::new(449))?;
        Ok((sheet, out))
    }

    fn union(&mut self, args: &Args) -> Res {
        let (sheet, ranges) = self.ranges(args)?;
        let mut areas: Vec<Area> = Vec::new();
        for area in ranges.into_iter().flatten() {
            if areas.iter().any(|a| a.covers(area)) {
                continue;
            }
            areas.retain(|a| !area.covers(*a));
            // Cells that are added one after the other become one area.
            let joins = areas.last_mut().filter(|last| {
                (last.left == area.left && last.right == area.right && last.bottom + 1 == area.top)
                    || (last.top == area.top
                        && last.bottom == area.bottom
                        && last.right + 1 == area.left)
            });
            match joins {
                Some(last) => *last = last.union(area),
                None => areas.push(area),
            }
        }
        self.charge_steps(areas.len())?;
        Ok(self.excel.range(sheet, areas, By::Cells))
    }

    fn intersect(&mut self, args: &Args) -> Res {
        let (sheet, ranges) = match self.ranges(args) {
            Ok(found) => found,
            // Ranges on different sheets have nothing in common.
            Err(fault) if fault.number == 1004 => return Ok(Value::Nothing),
            Err(fault) => return Err(fault),
        };
        let mut ranges = ranges.into_iter();
        let mut areas = ranges.next().unwrap_or_default();
        for other in ranges {
            self.charge_steps(areas.len() * other.len())?;
            areas = areas
                .iter()
                .flat_map(|a| other.iter().filter_map(|b| a.intersect(*b)))
                .collect();
        }
        if areas.is_empty() {
            return Ok(Value::Nothing);
        }
        Ok(self.excel.range(sheet, areas, By::Cells))
    }

    pub(super) fn workbooks_get(&mut self, name: &str, args: &Args) -> Res {
        match name {
            "count" => Ok(Value::Long(1)),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let index = self.plain(index)?;
                let is_this = match &index {
                    Value::Text(text) => text.eq_ignore_ascii_case(&self.excel.file_name),
                    index => super::super::convert::to_long(index)? == 1,
                };
                if is_this {
                    object(Thing::Workbook)
                } else {
                    self.refuse("use other workbooks (Workbooks)")
                }
            }
            "open" | "opentext" | "openxml" | "opendatabase" => {
                self.refuse("open other workbooks (Workbooks.Open)")
            }
            "add" => self.refuse("make other workbooks (Workbooks.Add)"),
            "close" => self.refuse("close workbooks (Workbooks.Close)"),
            _ => no_member(),
        }
    }

    pub(super) fn window_get(&mut self, name: &str, args: &Args) -> Res {
        let active = self.excel.active;
        let sheet = self.excel.book.sheet(active)?;
        match name {
            "displaygridlines" => Ok(Value::Bool(!sheet.hide_gridlines)),
            "freezepanes" => Ok(Value::Bool(sheet.freeze != (0, 0))),
            "splitrow" => Ok(self
                .excel
                .settings
                .get("splitrow")
                .cloned()
                .unwrap_or(sheet.freeze.0.into())),
            "splitcolumn" => Ok(self
                .excel
                .settings
                .get("splitcolumn")
                .cloned()
                .unwrap_or(sheet.freeze.1.into())),
            "scrollrow" | "scrollcolumn" => Ok(Value::Long(1)),
            "zoom" => Ok(Value::Long(100)),
            "activesheet" => object(Thing::Sheet(active)),
            "activecell" | "selection" | "rangeselection" => self.application_get(
                if name == "activecell" {
                    name
                } else {
                    "selection"
                },
                args,
            ),
            "selectedsheets" => {
                let active = SheetKind::Listed([self.excel.active].into());
                object(Thing::Sheets(active))
            }
            "caption" => Ok(self.excel.file_name.as_str().into()),
            "activate" | "smallscroll" | "largescroll" => {
                args.all();
                Ok(Value::Empty)
            }
            _ => no_member(),
        }
    }

    pub(super) fn window_put(&mut self, name: &str, value: Value) -> Res<()> {
        let active = self.excel.active;
        let sheet = self.excel.book.sheet(active)?.name.clone();
        match name {
            "displaygridlines" => {
                let shown = self.truth(&value, true)?;
                self.excel.book.apply(
                    serde_json::json!({"op": "sheet_view", "sheet": sheet, "gridlines": shown}),
                )
            }
            "splitrow" | "splitcolumn" => {
                let count = self.long(&value, 0)?.max(0);
                self.excel
                    .settings
                    .insert(name.to_owned(), Value::Long(count));
                Ok(())
            }
            "freezepanes" => {
                let is_frozen = self.truth(&value, false)?;
                let mut split = |name: &str| match self.excel.settings.remove(name) {
                    Some(Value::Long(count)) => count as u32,
                    _ => 0,
                };
                let (mut rows, mut columns) = (split("splitrow"), split("splitcolumn"));
                if (rows, columns) == (0, 0) {
                    // Without a split, everything above and before the cell stays.
                    let first = self.excel.selection().first()?;
                    (rows, columns) = (first.top, first.left);
                }
                if !is_frozen {
                    (rows, columns) = (0, 0);
                }
                self.excel.book.apply(
                    serde_json::json!({"op": "freeze", "sheet": sheet, "rows": rows, "columns": columns}),
                )
            }
            "scrollrow" | "scrollcolumn" | "zoom" | "view" | "windowstate" | "displayheadings"
            | "displayzeros" | "displayformulas" => Ok(()),
            _ => no_member(),
        }
    }

    /// Calls a public member of the workbook's modules for a macro by its name.
    fn find_macro(&self, name: &str) -> Option<(u32, u32)> {
        let name = Name::new(name);
        let (module, name) = match name.lower.rsplit_once('.') {
            Some((module, name)) => (Some(module), name),
            None => (None, &*name.lower),
        };
        self.modules.iter().enumerate().find_map(|(i, m)| {
            if module.is_some_and(|module| *m.name.lower != *module) || m.is_class() {
                return None;
            }
            use super::super::ast::ProcedureKind::{Function, Sub};
            m.procedure(name, &[Sub, Function])
                .map(|at| (i as u32, at as u32))
        })
    }

    fn invoke_with(
        &mut self,
        module: u32,
        at: u32,
        passed: Vec<super::super::machine::Passed>,
    ) -> Res {
        let count = self.module(module).procedures[at as usize].parameters.len();
        if passed.len() > count {
            return Err(Fault::new(450));
        }
        let mut passed = passed;
        passed.resize_with(count, || super::super::machine::Passed::Missing);
        self.invoke(module, at, None, passed)
    }
}
