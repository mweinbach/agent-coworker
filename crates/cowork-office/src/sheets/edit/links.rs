//! Links on cells, to addresses and to places in the workbook.

use super::cells::Content;
use super::objects::is_name;
use super::ops::Look;
use super::{Editor, element, split_range};
use crate::sheets::model::{Area, Value};
use crate::sheets::sheet_xml::ORDER;

/// What a link shows and where it leads. Null for the address removes it.
pub struct NewLink<'a> {
    pub address: &'a Option<Option<String>>,
    pub text: &'a Option<String>,
    pub tip: &'a Option<String>,
}

impl Editor<'_> {
    /// The place in the workbook that a link names, or nothing for an address outside.
    pub fn check_link(&self, address: &str) -> Result<Option<String>, String> {
        if let Some(target) = address.strip_prefix('#') {
            let (name, cells) = split_range(target)?;
            if let Some(name) = name {
                self.find_sheet(&name)?;
            }
            if Area::parse(&cells.replace('$', "")).is_none() && !is_name(cells) {
                return Err(format!(
                    "\"{address}\" is not a place in the workbook. Write it like \"#Data!A1\"."
                ));
            }
            return Ok(Some(target.to_owned()));
        }
        let known = ["https://", "http://", "mailto:"]
            .iter()
            .any(|s| address.to_lowercase().starts_with(s));
        if !known || address.contains(char::is_whitespace) {
            return Err(
                "A link starts with https://, http://, mailto:, or # for a place in the workbook."
                    .into(),
            );
        }
        Ok(None)
    }

    pub fn link(
        &mut self,
        range: &str,
        sheet: &Option<String>,
        new: &NewLink<'_>,
    ) -> Result<String, String> {
        let (sheet, area) = self.place(range, sheet)?;
        let address = new
            .address
            .as_ref()
            .ok_or("Give the \"address\", or null to remove a link.")?;
        let root = &mut self.xml_mut(sheet)?.doc.root;
        if let Some(links) = root.child_mut("hyperlinks") {
            links.retain_elements(|l| {
                let own = l.attr("ref").and_then(|r| Area::parse(&r));
                own.is_none_or(|a| a.intersect(area).is_none())
            });
            if links.elements().next().is_none() {
                root.remove_all("hyperlinks");
            }
        }
        let place = self.name_of(sheet, area);
        let Some(address) = address else {
            return Ok(format!("Removed the links of {place}."));
        };
        let prefix = self.xml(sheet)?.prefix().to_owned();
        let mut item = element(&prefix, "hyperlink").with("ref", area);
        match self.check_link(address)? {
            Some(target) => item.set_attr("location", &target),
            None => {
                let owner = self.file.sheets[sheet].part.clone();
                let id = self
                    .file
                    .package
                    .add_external_link(&owner, "hyperlink", address)?;
                let attr = self.link_attribute(sheet)?;
                item.set_attr(&attr, &id);
            }
        }
        if let Some(tip) = new.tip.as_deref().filter(|t| !t.is_empty()) {
            item.set_attr("tooltip", &tip.chars().take(255).collect::<String>());
        }
        let root = &mut self.xml_mut(sheet)?.doc.root;
        root.ensure_ordered("hyperlinks", ORDER).push(item);
        if let Some(text) = new.text {
            self.set_cell(
                sheet,
                area.top,
                area.left,
                Content::Value(Value::text(text)),
            )?;
        }
        let look = Look {
            underline: Some(true),
            color: Some("#0563C1".into()),
            ..Look::default()
        };
        self.format(&place, &None, &look)?;
        Ok(format!("Linked {place} to {address}."))
    }
}
