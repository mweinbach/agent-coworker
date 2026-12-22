//! Protecting sheets and the list of sheets, with or without a password.
//!
//! The app itself does not keep to it, so other operations still work. Excel and macros do.

use super::Editor;
use super::sheets::WORKBOOK_ORDER;
use crate::sheets::model::Area;
use crate::sheets::protection::{
    PARTS, Password, Protection, WorkbookLock, read_lock, read_protection, write_edit_range,
    write_lock, write_protection,
};
use crate::sheets::sheet_xml::ORDER;
use crate::sheets::xml::Element;

const WRONG: &str = "The password is not right. Capital letters count.";
const MAX_RANGES: usize = 1_000;
/// What Excel allows when nothing else is said.
const USUAL: [&str; 2] = ["select_locked", "select_unlocked"];

fn new_password(text: &Option<String>) -> Result<Option<Password>, String> {
    let text = text.as_deref().filter(|t| !t.is_empty());
    text.map(Password::new).transpose()
}

/// Checks the password of something that is protected.
fn check(own: Option<&Password>, given: &Option<String>, what: &str) -> Result<(), String> {
    let Some(own) = own else { return Ok(()) };
    let Some(given) = given else {
        return Err(format!(
            "{what} is protected with a password. Give it as \"password\"."
        ));
    };
    match own.fits(given)? {
        true => Ok(()),
        false => Err(WRONG.into()),
    }
}

impl Editor<'_> {
    pub fn protect_sheet(
        &mut self,
        sheet: &Option<String>,
        password: &Option<String>,
        allow: &Option<Vec<String>>,
    ) -> Result<String, String> {
        let sheet = self.sheet(sheet)?;
        let name = self.sheet_name(sheet).to_owned();
        let old = read_protection(&self.xml(sheet)?.doc.root);
        if old.is_some_and(|p| p.password.is_some()) {
            return Err(format!(
                "Sheet \"{name}\" is already protected with a password. Use unprotect_sheet first."
            ));
        }
        let mut allowed = Vec::new();
        for part in allow.iter().flatten() {
            let known = PARTS.iter().find(|p| p.0 == part);
            let known = known.ok_or_else(|| {
                let names: Vec<&str> = PARTS.iter().map(|p| p.0).collect();
                format!(
                    "\"{part}\" cannot be allowed. Use some of: {}.",
                    names.join(", ")
                )
            })?;
            allowed.push(known.0);
        }
        if allow.is_none() {
            allowed.extend(USUAL);
        }
        // In the order in which a file is read.
        let parts = PARTS.iter().map(|p| p.0);
        let allowed = parts.filter(|p| allowed.contains(p)).collect();
        let protection = Protection {
            password: new_password(password)?,
            allowed,
        };
        let xml = self.xml_mut(sheet)?;
        let new = write_protection(xml.prefix(), &protection);
        xml.doc.root.remove_all("sheetProtection");
        xml.doc.root.insert_ordered(new, ORDER);
        Ok(format!("Protected sheet \"{name}\"."))
    }

    pub fn unprotect_sheet(
        &mut self,
        sheet: &Option<String>,
        password: &Option<String>,
    ) -> Result<String, String> {
        let sheet = self.sheet(sheet)?;
        let name = self.sheet_name(sheet).to_owned();
        let old = read_protection(&self.xml(sheet)?.doc.root);
        let own = old.as_ref().and_then(|p| p.password.as_ref());
        check(own, password, &format!("Sheet \"{name}\""))?;
        let root = &mut self.xml_mut(sheet)?.doc.root;
        root.remove_all("sheetProtection");
        Ok(format!("Sheet \"{name}\" is not protected any more."))
    }

    pub fn protect_workbook(&mut self, password: &Option<String>) -> Result<String, String> {
        if read_lock(&self.file.workbook.root).structure {
            return Err("The workbook is already protected. Use unprotect_workbook first.".into());
        }
        let lock = WorkbookLock {
            structure: true,
            password: new_password(password)?,
        };
        let root = &mut self.file.workbook.root;
        let own = root.ensure_ordered("workbookProtection", WORKBOOK_ORDER);
        write_lock(own, &lock);
        self.workbook_changed = true;
        Ok("Protected the list of sheets.".into())
    }

    pub fn unprotect_workbook(&mut self, password: &Option<String>) -> Result<String, String> {
        let root = &mut self.file.workbook.root;
        check(read_lock(root).password.as_ref(), password, "The workbook")?;
        if let Some(own) = root.child_mut("workbookProtection") {
            write_lock(own, &WorkbookLock::default());
            if own.attrs().next().is_none() {
                root.remove_all("workbookProtection");
            }
            self.workbook_changed = true;
        }
        Ok("The list of sheets is not protected any more.".into())
    }

    /// Names cells that can be changed while the sheet is protected, or takes the name away.
    pub fn allow_edits(
        &mut self,
        sheet: &Option<String>,
        name: &str,
        range: Option<&str>,
        password: &Option<String>,
    ) -> Result<String, String> {
        if name.trim().is_empty() || name.chars().count() > 255 {
            return Err("\"name\" has between 1 and 255 characters.".into());
        }
        let (sheet, area): (usize, Option<Area>) = match range {
            Some(range) => {
                let (sheet, area) = self.place(range, sheet)?;
                (sheet, Some(area))
            }
            None => (self.sheet(sheet)?, None),
        };
        let password = new_password(password)?;
        let xml = self.xml_mut(sheet)?;
        let prefix = xml.prefix().to_owned();
        let root = &mut xml.doc.root;
        let is_own = |e: &Element| e.attr("name").is_some_and(|n| n.eq_ignore_ascii_case(name));
        if let Some(list) = root.child_mut("protectedRanges") {
            if area.is_none() && !list.elements().any(is_own) {
                return Err(format!("There is no range \"{name}\" that can be edited."));
            }
            list.retain_elements(|e| !is_own(e));
        }
        let Some(area) = area else {
            let is_empty = |list: &Element| list.elements().next().is_none();
            if root.child("protectedRanges").is_some_and(is_empty) {
                root.remove_all("protectedRanges");
            }
            return Ok(format!("Removed the range \"{name}\"."));
        };
        let list = root.ensure_ordered("protectedRanges", ORDER);
        if list.elements().count() >= MAX_RANGES {
            return Err("The sheet has too many such ranges.".into());
        }
        list.push(write_edit_range(&prefix, name, area, password.as_ref()));
        Ok(format!(
            "{} can be changed while the sheet is protected.",
            self.name_of(sheet, area)
        ))
    }
}
