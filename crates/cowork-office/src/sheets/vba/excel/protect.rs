//! Protection of sheets and of the workbook, and the cells that stay open.

use serde_json::json;

use super::super::convert::to_long;
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::features::Feature;
use super::{By, Thing, no_member, object};
use crate::sheets::protection::{EditRange, Password};

/// The members that allow something, with the name of it in operations, in the order in which
/// Worksheet.Protect takes them.
const ALLOWED: [(&str, &str); 11] = [
    ("allowformattingcells", "format_cells"),
    ("allowformattingcolumns", "format_columns"),
    ("allowformattingrows", "format_rows"),
    ("allowinsertingcolumns", "insert_columns"),
    ("allowinsertingrows", "insert_rows"),
    ("allowinsertinghyperlinks", "insert_links"),
    ("allowdeletingcolumns", "delete_columns"),
    ("allowdeletingrows", "delete_rows"),
    ("allowsorting", "sort"),
    ("allowfiltering", "filter"),
    ("allowusingpivottables", "pivot_tables"),
];

/// The setting that keeps Worksheet.EnableSelection until the sheet is protected.
pub(super) fn selection_key(sheet: u32) -> String {
    format!("enableselection {sheet}")
}

impl Machine<'_> {
    fn password(&mut self, value: &Value) -> Res<Option<String>> {
        if matches!(value, Value::Missing | Value::Empty | Value::Nothing) {
            return Ok(None);
        }
        Ok(Some(self.text(value)?).filter(|t| !t.is_empty()))
    }

    fn check_password(own: Option<&Password>, given: Option<&str>, how: &str) -> Res<()> {
        let Some(own) = own else { return Ok(()) };
        match given {
            None => Err(Fault::excel(format!(
                "This is protected with a password. Give it to {how}."
            ))),
            Some(given) => match own.fits(given).map_err(Fault::excel)? {
                true => Ok(()),
                false => Err(Fault::excel(
                    "The password is not right. Upper and lower case letters are different.",
                )),
            },
        }
    }

    pub(super) fn protect_sheet(&mut self, id: u32, args: &Args) -> Res {
        let mut names = vec![
            "password",
            "drawingobjects",
            "contents",
            "scenarios",
            "userinterfaceonly",
        ];
        names.extend(ALLOWED.iter().map(|a| a.0));
        let given = args.bind_list(&names)?;
        let password = self.password(&given[0])?;
        let sheet = self.excel.book.sheet(id)?;
        let (name, old) = (sheet.name.clone(), sheet.protection.clone());
        if let Some(old) = &old {
            let own = old.password.as_ref();
            Self::check_password(own, password.as_deref(), "Worksheet.Protect")?;
            let known = password.clone();
            self.excel
                .book
                .apply(json!({"op": "unprotect_sheet", "sheet": name, "password": known}))?;
        }
        let mut allow = Vec::new();
        let key = selection_key(id);
        let selection = self.excel.settings.get(&key).cloned();
        match selection.map(|s| to_long(&s)).transpose()? {
            // Nothing can be selected, or only cells that are open.
            Some(-4142) => {}
            Some(1) => allow.push("select_unlocked"),
            _ => allow.extend(["select_locked", "select_unlocked"]),
        }
        for (value, part) in [(&given[1], "objects"), (&given[3], "scenarios")] {
            if !self.truth(value, true)? {
                allow.push(part);
            }
        }
        for (value, (_, part)) in given[5..].iter().zip(ALLOWED) {
            if self.truth(value, false)? {
                allow.push(part);
            }
        }
        if !self.truth(&given[2], true)? {
            self.excel
                .note("A sheet is protected with its cells here. Set Locked to False for cells that stay open.");
        }
        self.excel.book.apply(
            json!({"op": "protect_sheet", "sheet": name, "password": password, "allow": allow}),
        )?;
        let is_open = self.truth(&given[4], false)?;
        self.excel.book.trust(id, is_open);
        Ok(Value::Empty)
    }

    pub(super) fn unprotect_sheet(&mut self, id: u32, args: &Args) -> Res {
        let [password] = args.bind(["password"])?;
        let password = self.password(&password)?;
        let sheet = self.excel.book.sheet(id)?;
        let Some(old) = sheet.protection.clone() else {
            return Ok(Value::Empty);
        };
        let name = sheet.name.clone();
        let own = old.password.as_ref();
        Self::check_password(own, password.as_deref(), "Worksheet.Unprotect")?;
        self.excel
            .book
            .apply(json!({"op": "unprotect_sheet", "sheet": name, "password": password}))?;
        Ok(Value::Empty)
    }

    pub(super) fn protect_workbook(&mut self, args: &Args) -> Res {
        let [password, structure, _] = args.bind(["password", "structure", "windows"])?;
        let password = self.password(&password)?;
        if self.excel.book.model.lock.structure || !self.truth(&structure, true)? {
            return Ok(Value::Empty);
        }
        self.excel
            .book
            .apply(json!({"op": "protect_workbook", "password": password}))?;
        Ok(Value::Empty)
    }

    pub(super) fn unprotect_workbook(&mut self, args: &Args) -> Res {
        let [password] = args.bind(["password"])?;
        let password = self.password(&password)?;
        let lock = self.excel.book.model.lock.clone();
        if !lock.structure {
            return Ok(Value::Empty);
        }
        let own = lock.password.as_ref();
        Self::check_password(own, password.as_deref(), "Workbook.Unprotect")?;
        self.excel
            .book
            .apply(json!({"op": "unprotect_workbook", "password": password}))?;
        Ok(Value::Empty)
    }

    pub(super) fn protection_get(&mut self, sheet: u32, name: &str) -> Res {
        let protection = self.excel.book.sheet(sheet)?.protection.as_ref();
        let allows = |part: &str| protection.is_some_and(|p| p.allows(part));
        let is_on = protection.is_some();
        if let Some((_, part)) = ALLOWED.iter().find(|a| a.0 == name) {
            return Ok(allows(part).into());
        }
        match name {
            "alloweditranges" => object(Thing::Feature(Feature::EditRanges(sheet))),
            "protectcontents" => Ok(is_on.into()),
            "protectdrawingobjects" => Ok((is_on && !allows("objects")).into()),
            "protectscenarios" => Ok((is_on && !allows("scenarios")).into()),
            "protectionmode" => Ok(self.excel.book.is_trusted(sheet).into()),
            _ => no_member(),
        }
    }

    fn edit_range(&mut self, sheet: u32, title: &str) -> Res<EditRange> {
        let mut ranges = self.excel.book.sheet(sheet)?.edit_ranges.iter();
        let found = ranges.find(|r| r.name.eq_ignore_ascii_case(title));
        found
            .cloned()
            .ok_or_else(|| Fault::with(424, "The range was deleted."))
    }

    pub(super) fn edit_ranges_get(&mut self, sheet: u32, name: &str, args: &Args) -> Res {
        match name {
            "count" => Ok(self.excel.book.sheet(sheet)?.edit_ranges.len().into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let index = self.plain(index)?;
                let ranges = &self.excel.book.sheet(sheet)?.edit_ranges;
                let found = match &index {
                    Value::Text(text) => ranges.iter().find(|r| r.name.eq_ignore_ascii_case(text)),
                    index => usize::try_from(to_long(index)? - 1)
                        .ok()
                        .and_then(|i| ranges.get(i)),
                };
                let found = found.ok_or_else(|| Fault::new(9))?.name.clone();
                object(Thing::Feature(Feature::EditRange(sheet, found)))
            }
            "add" => {
                let [title, range, password] = args.bind(["title", "range", "password"])?;
                let title = self.text(&title)?;
                let password = self.password(&password)?;
                let range = self.range_argument(&range)?;
                let own = self.excel.book.name(range.sheet, range.first()?)?;
                self.excel.book.apply(
                    json!({"op": "allow_edits", "name": title, "range": own, "password": password}),
                )?;
                object(Thing::Feature(Feature::EditRange(sheet, title)))
            }
            _ => no_member(),
        }
    }

    pub(super) fn edit_range_get(&mut self, sheet: u32, title: &str, name: &str) -> Res {
        let found = self.edit_range(sheet, title)?;
        match name {
            "" | "title" => Ok(found.name.into()),
            "range" => Ok(self.excel.range(sheet, found.areas, By::Cells)),
            "delete" => {
                let on = self.excel.book.sheet(sheet)?.name.clone();
                self.excel
                    .book
                    .apply(json!({"op": "allow_edits", "sheet": on, "name": found.name}))?;
                Ok(Value::Empty)
            }
            "users" | "changepassword" | "unprotect" => Err(Fault::with(
                438,
                "Delete the range and add it again to change who can use it.",
            )),
            _ => no_member(),
        }
    }

    pub(super) fn edit_range_put(
        &mut self,
        sheet: u32,
        title: &str,
        name: &str,
        value: &Value,
    ) -> Res<()> {
        let found = self.edit_range(sheet, title)?;
        // The password is known only as its hash, so it cannot move to another entry.
        if found.has_password {
            return Err(Fault::excel(
                "The range has a password. Delete the range and add it again to change it.",
            ));
        }
        match name {
            "range" => {
                let range = self.range_argument(value)?;
                let own = self.excel.book.name(range.sheet, range.first()?)?;
                self.excel
                    .book
                    .apply(json!({"op": "allow_edits", "name": found.name, "range": own}))
            }
            _ => no_member(),
        }
    }
}
