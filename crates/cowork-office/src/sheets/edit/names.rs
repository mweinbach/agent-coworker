//! Names for cells and formulas.

use super::objects::{absolute, is_name};
use super::{Editor, split_range};
use crate::sheets::formula::parse::parse;
use crate::sheets::formula::rewrite::{to_file, uses_name};
use crate::sheets::formula::token::same_name;
use crate::sheets::model::Area;

const MAX_COMMENT: usize = 255;

/// The parts of a name besides itself. What is missing stays as it is.
pub struct NameChange<'a> {
    pub refers_to: Option<&'a str>,
    /// The sheet that the name belongs to, or none for the whole workbook.
    pub scope: Option<&'a str>,
    pub hidden: Option<bool>,
    pub comment: Option<&'a str>,
}

impl Editor<'_> {
    pub fn define_name(&mut self, name: &str, change: &NameChange<'_>) -> Result<String, String> {
        if !is_name(name) {
            return Err(format!(
                "\"{name}\" cannot be a name. Start with a letter, use letters, digits, and _, and do not look like a cell address."
            ));
        }
        let scope = change.scope.map(|s| self.find_sheet(s)).transpose()?;
        if let Some(refers_to) = change.refers_to {
            let text = refers_to.trim().trim_start_matches('=');
            let (prefix, address) = split_range(text)?;
            let area = Area::parse(&address.replace('$', ""));
            // Without dollar signs a name would count from the cell that uses it.
            let target = match (prefix, area) {
                (Some(sheet), Some(area)) => {
                    let sheet = self.find_sheet(&sheet)?;
                    format!("{}!{}", self.quoted_name(sheet), absolute(area))
                }
                (None, Some(_)) => {
                    return Err(format!(
                        "Say which sheet {address} is on, as in \"Data!{address}\"."
                    ));
                }
                _ => {
                    parse(text)?;
                    to_file(text, None)
                }
            };
            self.set_name(name, scope, Some(&target))?;
        }
        let list = self.file.workbook.root.child_mut("definedNames");
        let entry = list.into_iter().flat_map(|l| l.elements_mut()).find(|e| {
            e.index("localSheetId") == scope && e.attr("name").is_some_and(|n| same_name(&n, name))
        });
        let entry = entry.ok_or_else(|| {
            format!("There is no name \"{name}\". Say what it stands for with \"refers_to\".")
        })?;
        match change.hidden {
            Some(true) => entry.set_attr("hidden", "1"),
            Some(false) => entry.remove_attr("hidden"),
            None => {}
        }
        match change.comment {
            Some("") => entry.remove_attr("comment"),
            Some(text) => {
                let text: String = text.chars().take(MAX_COMMENT).collect();
                entry.set_attr("comment", &text);
            }
            None => {}
        }
        let target = entry.text();
        self.workbook_changed = true;
        if change.refers_to.is_some() {
            self.touch_users(|f| uses_name(f, name))?;
        }
        Ok(format!("Defined the name \"{name}\" as {target}."))
    }

    pub fn delete_name(&mut self, name: &str, scope: Option<&str>) -> Result<String, String> {
        let sheet = scope.map(|s| self.find_sheet(s)).transpose()?;
        if name.starts_with("_xlnm") || !self.set_name(name, sheet, None)? {
            return Err(match scope {
                Some(scope) => format!("There is no name \"{name}\" for sheet \"{scope}\"."),
                None => format!(
                    "There is no name \"{name}\" for the whole workbook. Say which \"sheet\" it belongs to if it is one of a sheet."
                ),
            });
        }
        self.touch_users(|f| uses_name(f, name))?;
        Ok(format!("Deleted the name \"{name}\"."))
    }
}
