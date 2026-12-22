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
use super::{By, Thing, no_member, object};
use crate::sheets::formula::is_supported;
use crate::sheets::model::Area;

/// Members of Application that would reach outside of the workbook.
const REFUSED: [(&str, &str); 26] = [
    ("templatespath", "use folders (Application.TemplatesPath)"),
    ("startuppath", "use folders (Application.StartupPath)"),
    ("librarypath", "use folders (Application.LibraryPath)"),
    (
        "userlibrarypath",
        "use folders (Application.UserLibraryPath)",
    ),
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
const SETTINGS: [(&str, Setting); 42] = [
    ("alertbeforeoverwriting", Setting::Bool(true)),
    ("autoformatasyoutypereplacehyperlinks", Setting::Bool(true)),
    ("autorecover", Setting::Bool(false)),
    ("celldraganddrop", Setting::Bool(true)),
    ("copyobjectswithcells", Setting::Bool(true)),
    ("displayclipboardwindow", Setting::Bool(false)),
    ("displaydocumentactiontaskpane", Setting::Bool(false)),
    ("displayexcel4menus", Setting::Bool(false)),
    ("displayfunctiontooltips", Setting::Bool(true)),
    ("displayscrollbars", Setting::Bool(true)),
    ("editdirectlyincell", Setting::Bool(true)),
    ("extendlist", Setting::Bool(true)),
    ("fixeddecimal", Setting::Bool(false)),
    ("fixeddecimalplaces", Setting::Long(2)),
    ("moveafterreturn", Setting::Bool(true)),
    ("moveafterreturndirection", Setting::Long(-4121)),
    ("sheetsinnewworkbook", Setting::Long(1)),
    ("usesystemseparators", Setting::Bool(true)),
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

/// What the settings of a country are, which are those of the United States here.
fn international(index: i32) -> Res {
    Ok(match index {
        // The country of Excel, and the one of the computer.
        1 | 2 => Value::Long(1),
        3 => ".".into(),
        4 | 5 => ",".into(),
        6 => "R".into(),
        7 => "C".into(),
        8 => "r".into(),
        9 => "c".into(),
        10 => "[".into(),
        11 => "]".into(),
        12 => "{".into(),
        13 => "}".into(),
        14 => ",".into(),
        15 => ";".into(),
        16 => "@".into(),
        17 => "/".into(),
        18 => ":".into(),
        19 => "y".into(),
        20 => "m".into(),
        21 => "d".into(),
        22 => "h".into(),
        23 => "m".into(),
        24 => "s".into(),
        25 => "$".into(),
        26 => "General".into(),
        27 => Value::Long(2),
        28 => Value::Long(0),
        29 | 30 => Value::Long(2),
        // The order of a date: month, day, year.
        32 => Value::Long(0),
        33 | 35 => Value::Bool(false),
        37 | 38 | 39 | 40 | 41 | 42 | 43 => Value::Bool(true),
        _ => return Err(Fault::new(1004)),
    })
}

impl Machine<'_> {
    /// Application.Goto, with a range, a name, or an address with rows and columns by number.
    fn go_to(&mut self, args: &Args) -> Res {
        let [place, scroll] = args.bind(["reference", "scroll"])?;
        let active = self.excel.active;
        let range = match &place {
            Value::Object(target) => match target.as_excel() {
                Some(Thing::Range(range)) => range.clone(),
                _ => return Err(Fault::new(13)),
            },
            Value::Missing => {
                return Err(Fault::excel("Give the place to go to, such as \"R5C3\"."));
            }
            text => {
                let text = self.text(text)?;
                let text = text.trim_start_matches('=');
                // Recorded macros give rows and columns by number. Others give a name.
                let found = match self.sheet_range(active, &super::super::r1c1::to_a1(text, 0, 0)) {
                    Ok(found) => found,
                    Err(_) => self.sheet_range(active, text)?,
                };
                self.range_argument(&found)?
            }
        };
        if self.excel.active != range.sheet {
            self.sheet_get(range.sheet, "activate", &Args::default())?;
        }
        self.select(&range)?;
        if self.truth(&scroll, false)? {
            let first = range.first()?;
            self.scroll_to(first.top, first.left)?;
        }
        Ok(Value::Bool(true))
    }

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
                if let Some(chosen) = self.chosen_shapes() {
                    return object(chosen);
                }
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
            "goto" => self.go_to(args),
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
            "caller" => Ok(match &self.excel.caller {
                Some(name) => name.as_str().into(),
                None => Value::Error(2023),
            }),
            "international" => {
                let [index] = args.bind(["index"])?;
                international(self.long(&index, 0)?)
            }
            "left" | "top" | "width" | "height" | "usablewidth" | "usableheight" => {
                Ok(super::windows::window_size(name).into())
            }
            "calculationstate" => Ok(Value::Long(0)),
            "ready" => Ok(Value::Bool(true)),
            "selectedsheets" => object(self.chosen_sheets()),
            "standardfont" => {
                let font = &self.excel.book.model.style(0).font;
                Ok((&*font.name).into())
            }
            "standardfontsize" => Ok(f64::from(self.excel.book.model.style(0).font.size).into()),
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
            self.excel.shapes.copied = None;
            return Ok(());
        }
        if SETTINGS.iter().any(|s| s.0 == name) {
            let value = self.plain(value)?;
            self.excel.settings.insert(name.to_owned(), value);
            return Ok(());
        }
        if matches!(name, "decimalseparator" | "thousandsseparator") {
            self.excel
                .note("Numbers keep the point and the commas that they have here.");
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
