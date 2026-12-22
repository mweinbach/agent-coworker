//! The title of a workbook and similar texts, and properties that people add.

use std::collections::BTreeMap;

use serde_json::Value as Json;

use super::Editor;
use super::ops::Action;
use crate::sheets::properties::{CORE, CUSTOM, TEXTS};
use crate::sheets::xml::{Document, Element};

const MAX_TEXT: usize = 32_767;
const MAX_CUSTOM: usize = 1_000;
const CORE_LINK: &str =
    "http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties";
const CORE_TYPE: &str = "application/vnd.openxmlformats-package.core-properties+xml";
const CORE_ROOT: &str = r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" xmlns:dcmitype="http://purl.org/dc/dcmitype/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"/>"#;
const CUSTOM_TYPE: &str = "application/vnd.openxmlformats-officedocument.custom-properties+xml";
const CUSTOM_ROOT: &str = r#"<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/custom-properties" xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes"/>"#;
/// Marks properties that people add.
const FORMAT: &str = "{D5CDD505-2E9C-101B-9397-08002B2CF9AE}";
const VALUES: &str = "http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes";

impl Editor<'_> {
    /// The part with properties of one kind, which is made when it is missing.
    fn properties_part(
        &mut self,
        kind: &str,
        link: &str,
        name: &str,
        content_type: &str,
        root: &str,
    ) -> Result<String, String> {
        let links = self.file.package.relationships("")?;
        if let Some(known) = links.iter().find(|l| l.kind == kind && !l.external)
            && self.file.package.contains(&known.target)
        {
            return Ok(known.target.clone());
        }
        let root = Document::parse(root)?;
        let package = &mut self.file.package;
        package.add_part(name, content_type, root.to_xml())?;
        package.add_relationship("", link, name)?;
        Ok(name.to_owned())
    }

    pub fn change_properties(&mut self, action: &Action) -> Result<String, String> {
        let Action::DocumentProperties {
            title,
            subject,
            keywords,
            comments,
            category,
            custom,
        } = action
        else {
            return Err("This does not change the properties.".into());
        };
        let texts = [title, subject, keywords, comments, category];
        if texts.iter().any(|t| t.is_some()) {
            let part =
                self.properties_part(CORE, CORE_LINK, "docProps/core.xml", CORE_TYPE, CORE_ROOT)?;
            let mut doc = self.document(&part)?;
            for ((_, name), text) in TEXTS.iter().zip(texts) {
                let Some(text) = text else { continue };
                if text.chars().count() > MAX_TEXT {
                    return Err(format!("A property has at most {MAX_TEXT} characters."));
                }
                doc.root.remove_all(crate::sheets::xml::local(name));
                if !text.is_empty() {
                    let mut e = Element::new(*name).with_text(text);
                    let prefix = name.split(':').next().unwrap_or_default();
                    let space = match prefix {
                        "dc" => "http://purl.org/dc/elements/1.1/",
                        _ => {
                            "http://schemas.openxmlformats.org/package/2006/metadata/core-properties"
                        }
                    };
                    e.set_attr(&format!("xmlns:{prefix}"), space);
                    doc.root.push(e);
                }
            }
            self.file.package.set(&part, doc.to_xml());
        }
        if let Some(custom) = custom {
            self.change_custom(custom)?;
        }
        Ok("Changed the properties of the workbook.".into())
    }

    fn change_custom(&mut self, custom: &BTreeMap<String, Json>) -> Result<(), String> {
        let part = self.properties_part(
            CUSTOM,
            CUSTOM,
            "docProps/custom.xml",
            CUSTOM_TYPE,
            CUSTOM_ROOT,
        )?;
        let mut doc = self.document(&part)?;
        let root = &mut doc.root;
        let prefix = root.prefix().to_owned();
        for (name, value) in custom {
            if name.trim().is_empty() || name.chars().count() > 255 {
                return Err("The name of a property has between 1 and 255 characters.".into());
            }
            let (kind, text) = match value {
                Json::Null => {
                    root.retain_elements(|e| e.attr("name").as_ref() != Some(name));
                    continue;
                }
                Json::String(text) if text.chars().count() > MAX_TEXT => {
                    return Err(format!("A property has at most {MAX_TEXT} characters."));
                }
                Json::String(text) => ("lpwstr", text.clone()),
                Json::Bool(value) => ("bool", value.to_string()),
                Json::Number(value) if value.is_i64() || value.is_u64() => {
                    match i32::try_from(value.as_i64().unwrap_or(i64::MAX)) {
                        Ok(value) => ("i4", value.to_string()),
                        Err(_) => ("r8", value.to_string()),
                    }
                }
                Json::Number(value) => ("r8", value.to_string()),
                _ => return Err("A property is a text, a number, or true or false.".into()),
            };
            let value = Element::new(format!("vt:{kind}"))
                .with("xmlns:vt", VALUES)
                .with_text(&text);
            let known = root
                .elements_mut()
                .find(|e| e.attr("name").as_ref() == Some(name));
            if let Some(known) = known {
                known.children.clear();
                known.push(value);
                continue;
            }
            if root.elements().count() >= MAX_CUSTOM {
                return Err("The workbook has too many properties.".into());
            }
            // The first number that the format leaves to people is 2.
            let last = root.elements().filter_map(|e| e.index("pid")).max();
            let entry = Element::new(format!("{prefix}property"))
                .with("fmtid", FORMAT)
                .with("pid", last.unwrap_or(1).max(1) + 1)
                .with("name", name)
                .with_child(value);
            root.push(entry);
        }
        self.file.package.set(&part, doc.to_xml());
        Ok(())
    }
}
