//! Defined names, of the whole workbook or of one sheet.

use serde_json::json;

use super::super::convert::{parse_number, to_long};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::r1c1;
use super::super::value::Value;
use super::{By, Range, Thing, no_member, object};
use crate::sheets::edit::split_range;
use crate::sheets::formula::rewrite::quote_sheet;
use crate::sheets::model::{Area, DefinedName};

/// Names that Excel gives to a part of a sheet have this before them in the file.
const OWN: &str = "_xlnm.";

/// Splits `Data!Rate` into the sheet and the name.
fn split(name: &str) -> (Option<String>, String) {
    match split_range(name) {
        Ok((sheet, own)) => (sheet, own.to_owned()),
        Err(_) => (None, name.to_owned()),
    }
}

impl Machine<'_> {
    /// The names in a list, with the numbers of the sheets that they belong to.
    fn names_in(&mut self, sheet: Option<u32>) -> Res<Vec<(DefinedName, Option<u32>)>> {
        self.excel.book.refresh_for_names()?;
        let book = &self.excel.book;
        let names = book.model.names.iter().filter(|n| !n.name.starts_with(OWN));
        let names = names.map(|n| (n.clone(), n.sheet.map(|i| book.id(i))));
        Ok(names
            .filter(|(_, own)| sheet.is_none() || *own == sheet)
            .collect())
    }

    /// A name by its text. One of the sheet comes before one of the workbook.
    fn find_name(&mut self, text: &str, sheet: Option<u32>) -> Res<Option<(String, Option<u32>)>> {
        self.excel.book.refresh_for_names()?;
        let (prefix, name) = split(text);
        let model = &self.excel.book.model;
        let given = prefix.and_then(|s| model.sheet_index(&s));
        let own = given.or(sheet.and_then(|id| self.excel.book.index(id).ok()));
        let active = self.excel.book.index(self.excel.active)?;
        let is_like = |n: &&DefinedName| {
            let known = n.name.strip_prefix(OWN).unwrap_or(&n.name);
            known.eq_ignore_ascii_case(&name)
        };
        let find = |place: Option<usize>| {
            model
                .names
                .iter()
                .filter(is_like)
                .find(|n| n.sheet == place)
        };
        let found = match own {
            Some(own) => find(Some(own)).or_else(|| find(None).filter(|_| given.is_none())),
            None => find(None).or_else(|| find(Some(active))),
        };
        Ok(found.map(|n| (n.name.clone(), n.sheet.map(|i| self.excel.book.id(i)))))
    }

    pub(super) fn names_get(&mut self, sheet: Option<u32>, name: &str, args: &Args) -> Res {
        match name {
            "count" => Ok(self.names_in(sheet)?.len().into()),
            "" | "item" => {
                let [index, _, refers] = args.bind(["index", "indexlocal", "refersto"])?;
                let found = if index.is_missing() && !refers.is_missing() {
                    let formula = self.name_formula(&refers)?;
                    let mut names = self.names_in(sheet)?.into_iter();
                    names
                        .find(|(n, _)| formula.trim_start_matches('=') == n.formula)
                        .map(|(n, own)| (n.name, own))
                } else {
                    let index = self.plain(index)?;
                    match &index {
                        Value::Text(text) => self.find_name(text, sheet)?,
                        index => {
                            let at = usize::try_from(to_long(index)? - 1).ok();
                            let names = self.names_in(sheet)?.into_iter();
                            at.and_then(|i| names.map(|(n, own)| (n.name, own)).nth(i))
                        }
                    }
                };
                let (name, own) = found.ok_or_else(|| Fault::excel("There is no such name."))?;
                object(Thing::Name(name, own))
            }
            "add" => {
                let [
                    name,
                    refers,
                    visible,
                    _,
                    _,
                    _,
                    local,
                    refers_local,
                    _,
                    r1c1,
                    r1c1_local,
                ] = args.bind([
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
                    "referstor1c1local",
                ])?;
                let name = if name.is_missing() { local } else { name };
                let name = self.text(&name)?;
                let refers = if refers.is_missing() {
                    refers_local
                } else {
                    refers
                };
                let r1c1 = if r1c1.is_missing() { r1c1_local } else { r1c1 };
                let formula = match (refers.is_missing(), &r1c1) {
                    (true, Value::Missing) => return Err(Fault::new(449)),
                    // A range means itself here as well.
                    (true, Value::Text(text)) => {
                        format!("={}", r1c1::to_a1(text.trim_start_matches('='), 0, 0))
                    }
                    (true, range) => self.name_formula(range)?,
                    (false, _) => self.name_formula(&refers)?,
                };
                let is_shown = self.truth(&visible, true)?;
                let (name, own) = self.define_name(&name, &formula, sheet, !is_shown)?;
                object(Thing::Name(name, own))
            }
            "parent" => object(sheet.map_or(Thing::Workbook, Thing::Sheet)),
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
        Ok(match parse_number(&text) {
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

    /// Defines a name and gives it as the file has it, with the sheet that it belongs to.
    pub(super) fn define_name(
        &mut self,
        name: &str,
        formula: &str,
        sheet: Option<u32>,
        is_hidden: bool,
    ) -> Res<(String, Option<u32>)> {
        let (prefix, name) = split(name);
        let own = match prefix {
            Some(prefix) => {
                let index = self.excel.book.model.sheet_index(&prefix);
                let index = index.ok_or_else(|| {
                    Fault::excel(format!("There is no sheet \"{prefix}\" for the name."))
                })?;
                Some(self.excel.book.id(index))
            }
            None => sheet,
        };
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
        let mut op = json!({"op": "define_name", "name": name, "refers_to": formula});
        if let Some(own) = own {
            op["sheet"] = self.excel.book.sheet(own)?.name.as_str().into();
        }
        if is_hidden {
            op["hidden"] = true.into();
        }
        self.excel.book.apply(op)?;
        Ok((name, own))
    }

    fn defined(&mut self, name: &str, sheet: Option<u32>) -> Res<DefinedName> {
        self.excel.book.refresh_for_names()?;
        let index = sheet.map(|id| self.excel.book.index(id)).transpose()?;
        let mut names = self.excel.book.model.names.iter();
        let found = names.find(|n| n.sheet == index && n.name.eq_ignore_ascii_case(name));
        found
            .cloned()
            .ok_or_else(|| Fault::with(424, format!("The name \"{name}\" was deleted.")))
    }

    pub(super) fn name_get(&mut self, defined: &str, sheet: Option<u32>, name: &str) -> Res {
        let found = self.defined(defined, sheet)?;
        let shown = found.name.strip_prefix(OWN).unwrap_or(&found.name);
        match name {
            "name" | "namelocal" => Ok(match sheet {
                Some(sheet) => {
                    let sheet = quote_sheet(&self.excel.book.sheet(sheet)?.name);
                    format!("{sheet}!{shown}").into()
                }
                None => shown.into(),
            }),
            "" | "refersto" | "referstolocal" | "value" => Ok(format!("={}", found.formula).into()),
            "referstor1c1" | "referstor1c1local" => {
                Ok(format!("={}", r1c1::from_a1(&found.formula, 0, 0)).into())
            }
            "referstorange" => {
                let from = sheet.unwrap_or(self.excel.active);
                self.sheet_range(from, &found.formula)
                    .map_err(|_| Fault::excel(format!("The name \"{shown}\" is not a range.")))
            }
            "visible" => Ok(Value::Bool(!found.hidden)),
            "comment" => Ok(found.comment.into()),
            "validworkbookparameter" => Ok(Value::Bool(false)),
            "index" => {
                let names = self.names_in(None)?;
                let place = names
                    .iter()
                    .position(|(n, own)| n.name == found.name && *own == sheet);
                Ok(place.map_or(0, |i| i + 1).into())
            }
            "parent" => object(sheet.map_or(Thing::Workbook, Thing::Sheet)),
            "delete" => {
                let mut op = json!({"op": "delete_name", "name": found.name});
                if let Some(sheet) = sheet {
                    op["sheet"] = self.excel.book.sheet(sheet)?.name.as_str().into();
                }
                self.excel.book.apply(op)?;
                Ok(Value::Empty)
            }
            _ => no_member(),
        }
    }

    pub(super) fn name_put(
        &mut self,
        defined: &str,
        sheet: Option<u32>,
        name: &str,
        value: Value,
    ) -> Res<()> {
        let found = self.defined(defined, sheet)?;
        let mut op = json!({"op": "define_name", "name": found.name});
        if let Some(sheet) = sheet {
            op["sheet"] = self.excel.book.sheet(sheet)?.name.as_str().into();
        }
        match name {
            "" | "refersto" | "value" | "referstolocal" => {
                let formula = self.name_formula(&value)?;
                return self
                    .define_name(&found.name, &formula, sheet, found.hidden)
                    .map(|_| ());
            }
            "referstor1c1" => {
                let text = self.text(&value)?;
                let formula = format!("={}", r1c1::to_a1(text.trim_start_matches('='), 0, 0));
                return self
                    .define_name(&found.name, &formula, sheet, found.hidden)
                    .map(|_| ());
            }
            "comment" => op["comment"] = self.text(&value)?.into(),
            "visible" => op["hidden"] = (!self.truth(&value, true)?).into(),
            "name" | "namelocal" => {
                return Err(Fault::with(
                    438,
                    "Names keep their text here. Add the new name with Names.Add and delete the old one.",
                ));
            }
            _ => return no_member(),
        }
        self.excel.book.apply(op)
    }
}
