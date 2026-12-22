//! The window: what part of the sheet it shows and how.

use serde_json::{Value as Json, json};

use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::features::Feature;
use super::{Thing, no_member, object};
use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS};

/// The views of a window by their number in Excel.
const VIEWS: [&str; 3] = ["normal", "page_breaks", "page_layout"];
/// The same as the file names them.
const FILE_VIEWS: [&str; 3] = ["normal", "pageBreakPreview", "pageLayout"];

/// The place and size of a usual window, in points, which macros use to place forms.
pub(super) fn window_size(name: &str) -> f64 {
    match name {
        "width" | "usablewidth" => 1_000.0,
        "height" | "usableheight" => 600.0,
        _ => 0.0,
    }
}

impl Machine<'_> {
    /// Adds a setting to the last operation when that is of the same kind and about the same
    /// sheet. Recorded macros set many of them in a row.
    pub(super) fn set_on_sheet(
        &mut self,
        kind: &str,
        sheet: u32,
        key: &str,
        value: Json,
    ) -> Res<()> {
        let name = self.excel.book.sheet(sheet)?.name.clone();
        let last = self.excel.book.last_logged().filter(|at| {
            let op = self.excel.book.logged(*at);
            op["op"] == kind && op["sheet"] == name.as_str()
        });
        match last {
            Some(at) => self.excel.book.revise(at, |op| op[key] = value),
            None => {
                let mut op = json!({"op": kind, "sheet": name});
                op[key] = value;
                self.excel.book.note(op);
                Ok(())
            }
        }
    }

    /// The first cell that shows, or the first one that scrolls when others stay in place.
    fn corner(&mut self) -> Res<(u32, u32)> {
        self.excel.book.refresh()?;
        let sheet = self.excel.book.sheet(self.excel.active)?;
        let corner = sheet.view.corner;
        Ok((corner.0.max(sheet.freeze.0), corner.1.max(sheet.freeze.1)))
    }

    pub(super) fn scroll_to(&mut self, row: u32, col: u32) -> Res<()> {
        let cell = Area::cell(row.min(MAX_ROWS - 1), col.min(MAX_COLS - 1));
        self.set_on_sheet(
            "sheet_view",
            self.excel.active,
            "corner",
            cell.to_string().into(),
        )
    }

    /// Moves what the window shows. A large step is about what fits on a screen.
    fn scroll(&mut self, args: &Args, step: (i64, i64)) -> Res {
        let given = args.bind(["down", "up", "toright", "toleft"])?;
        let mut by = [0; 4];
        for (by, value) in by.iter_mut().zip(&given) {
            *by = i64::from(self.long(value, 0)?);
        }
        let (row, col) = self.corner()?;
        let to = |at: u32, by: i64, limit: u32| {
            (i64::from(at) + by).clamp(0, i64::from(limit) - 1) as u32
        };
        let row = to(row, (by[0] - by[1]) * step.0, MAX_ROWS);
        self.scroll_to(row, to(col, (by[2] - by[3]) * step.1, MAX_COLS))?;
        Ok(Value::Empty)
    }

    pub(super) fn window_get(&mut self, name: &str, args: &Args) -> Res {
        self.excel.book.refresh()?;
        let active = self.excel.active;
        let sheet = self.excel.book.sheet(active)?;
        let setting = |name: &str, usual: u32| {
            let own = self.excel.settings.get(name).cloned();
            own.unwrap_or_else(|| usual.into())
        };
        match name {
            "displaygridlines" => Ok(Value::Bool(!sheet.hide_gridlines)),
            "displayheadings" => Ok(Value::Bool(!sheet.view.hide_headings)),
            "displayzeros" => Ok(Value::Bool(!sheet.view.hide_zeros)),
            "displayformulas" => Ok(Value::Bool(sheet.view.show_formulas)),
            "displayworkbooktabs"
            | "displayoutline"
            | "displayhorizontalscrollbar"
            | "displayverticalscrollbar"
            | "visible" => Ok(Value::Bool(true)),
            "freezepanes" | "split" => Ok(Value::Bool(sheet.freeze != (0, 0))),
            "splitrow" => Ok(setting(name, sheet.freeze.0)),
            "splitcolumn" => Ok(setting(name, sheet.freeze.1)),
            "scrollrow" => Ok((self.corner()?.0 + 1).into()),
            "scrollcolumn" => Ok((self.corner()?.1 + 1).into()),
            "zoom" => Ok(sheet.view.zoom.unwrap_or(100).into()),
            "view" => {
                let own = sheet.view.mode.as_deref();
                let at = FILE_VIEWS.iter().position(|v| Some(*v) == own).unwrap_or(0);
                Ok((at + 1).into())
            }
            "windowstate" => Ok(Value::Long(-4143)),
            "count" => Ok(Value::Long(1)),
            "" | "item" => {
                args.all();
                object(Thing::Window)
            }
            "left" | "top" | "width" | "height" | "usablewidth" | "usableheight" => {
                Ok(window_size(name).into())
            }
            "index" | "windownumber" => Ok(Value::Long(1)),
            "type" => Ok(Value::Long(1)),
            "tabratio" => Ok(Value::Double(0.6)),
            "panes" if args.is_empty() => object(Thing::Feature(Feature::Panes)),
            "panes" => self.panes_get("item", args),
            "activepane" => object(Thing::Feature(Feature::Panes)),
            "activesheet" => object(Thing::Sheet(active)),
            "activecell" | "selection" | "activechart" => self.application_get(name, args),
            "rangeselection" => {
                let range = self.excel.selection();
                object(Thing::Range(range))
            }
            "visiblerange" => {
                // About what fits into a window of the usual size.
                let (row, col) = self.corner()?;
                let last = ((row + 29).min(MAX_ROWS - 1), (col + 14).min(MAX_COLS - 1));
                Ok(self.excel.cells(active, Area::new((row, col), last)))
            }
            "selectedsheets" => object(self.chosen_sheets()),
            "caption" => Ok(self.excel.file_name.as_str().into()),
            "smallscroll" => self.scroll(args, (1, 1)),
            "largescroll" => self.scroll(args, (30, 15)),
            "scrollintoview" | "activate" | "activatenext" | "activateprevious"
            | "scrollworkbooktabs" => {
                args.all();
                Ok(Value::Empty)
            }
            "parent" => object(Thing::Workbook),
            "close" => self.refuse("close workbooks (Window.Close)"),
            "newwindow" => self.refuse("open other windows (Window.NewWindow)"),
            "printout" | "printpreview" => self.refuse("print (Window.PrintOut)"),
            _ => no_member(),
        }
    }

    pub(super) fn window_put(&mut self, name: &str, value: Value) -> Res<()> {
        let active = self.excel.active;
        let sheet = self.excel.book.sheet(active)?.name.clone();
        let shown = match name {
            "displaygridlines" => Some("gridlines"),
            "displayheadings" => Some("headings"),
            "displayzeros" => Some("zeros"),
            "displayformulas" => Some("formulas"),
            "displayworkbooktabs" => Some("tabs"),
            _ => None,
        };
        if let Some(key) = shown {
            let is_shown = self.truth(&value, true)?;
            return self.set_on_sheet("sheet_view", active, key, is_shown.into());
        }
        match name {
            "zoom" => {
                let zoom = match self.plain(value)? {
                    // True fits the selection, which depends on the size of the window.
                    Value::Bool(_) => return Ok(()),
                    value => super::super::convert::to_long(&value)?,
                };
                if !(10..=400).contains(&zoom) {
                    return Err(Fault::excel("Zoom is between 10 and 400 percent."));
                }
                self.set_on_sheet("sheet_view", active, "zoom", zoom.into())
            }
            "view" => {
                let at = usize::try_from(self.long(&value, 1)? - 1).ok();
                let view = at.and_then(|i| VIEWS.get(i));
                let view = *view.ok_or_else(|| Fault::new(5))?;
                self.set_on_sheet("sheet_view", active, "mode", view.into())
            }
            "scrollrow" | "scrollcolumn" => {
                let at = self.long(&value, 1)? - 1;
                let at = u32::try_from(at).map_err(|_| Fault::new(1004))?;
                let (row, col) = self.corner()?;
                match name {
                    "scrollrow" => self.scroll_to(at, col),
                    _ => self.scroll_to(row, at),
                }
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
                    json!({"op": "freeze", "sheet": sheet, "rows": rows, "columns": columns}),
                )
            }
            "split" => {
                // A split that stays in place is all that there is.
                if !self.truth(&value, false)? {
                    self.excel.settings.remove("splitrow");
                    self.excel.settings.remove("splitcolumn");
                }
                Ok(())
            }
            "windowstate"
            | "width"
            | "height"
            | "left"
            | "top"
            | "caption"
            | "tabratio"
            | "visible"
            | "enableresize"
            | "displayoutline"
            | "displayrulers"
            | "displayhorizontalscrollbar"
            | "displayverticalscrollbar"
            | "displaywhitespace"
            | "autofilterdategrouping"
            | "displayrighttoleft" => Ok(()),
            _ => no_member(),
        }
    }

    /// A window that is not split has one pane, which is the window itself.
    pub(super) fn panes_get(&mut self, name: &str, args: &Args) -> Res {
        match name {
            "count" => Ok(Value::Long(1)),
            "" | "item" => {
                args.all();
                object(Thing::Feature(Feature::Panes))
            }
            "scrollrow" | "scrollcolumn" | "visiblerange" | "smallscroll" | "largescroll"
            | "activate" | "index" => self.window_get(name, args),
            "parent" => object(Thing::Window),
            _ => no_member(),
        }
    }
}
