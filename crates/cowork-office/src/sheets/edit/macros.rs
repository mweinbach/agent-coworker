//! Changes to the code of the macros, and the first macro of a workbook.

use super::{Editor, element};
use crate::sheets::older::is_compound_file;
use crate::sheets::package::Package;
use crate::sheets::sheet_xml::ORDER;
use crate::sheets::vba::{CodeChange, Owner, change_code, new_project, project_part};
use crate::sheets::xlsx::workbook_part;
use crate::vba::DAMAGED;

use super::sheets::WORKBOOK_ORDER;

const PART: &str = "xl/vbaProject.bin";
const PART_TYPE: &str = "application/vnd.ms-office.vbaProject";
const LINK: &str = "http://schemas.microsoft.com/office/2006/relationships/vbaProject";
/// The types of a workbook and a template without macros, and those with.
const MAIN_TYPES: [(&str, &str); 2] = [
    (
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
        "application/vnd.ms-excel.sheet.macroEnabled.main+xml",
    ),
    (
        "application/vnd.openxmlformats-officedocument.spreadsheetml.template.main+xml",
        "application/vnd.ms-excel.template.macroEnabled.main+xml",
    ),
];

/// Whether a workbook of one type becomes one of the other by getting macros.
pub fn gets_macros(from: &str, to: &str) -> bool {
    matches!((from, to), ("xlsx", "xlsm") | ("xltx", "xltm"))
}

/// The same workbook with the type that can hold macros.
pub fn allow_macros(xlsx: &[u8]) -> Result<Vec<u8>, String> {
    let mut package = Package::open(xlsx)?;
    let main = workbook_part(&mut package)?;
    let own = package.content_type(&main)?;
    let new = MAIN_TYPES
        .iter()
        .find(|(plain, _)| own.as_deref() == Some(plain));
    if let Some((_, new)) = new {
        package.set_content_type(&main, new)?;
    }
    package.save()
}

/// Whether the macros of a workbook carry a digital signature.
pub fn has_signed_macros(xlsx: &[u8]) -> bool {
    if is_compound_file(xlsx) {
        return crate::vba::is_signed(xlsx);
    }
    let links = Package::open(xlsx).and_then(|mut package| match project_part(&mut package)? {
        Some(part) => package.relationships(&part),
        None => Ok(Vec::new()),
    });
    links.is_ok_and(|links| links.iter().any(|link| is_signature(&link.kind)))
}

fn is_signature(kind: &str) -> bool {
    kind.starts_with("vbaProjectSignature")
}

impl Editor<'_> {
    pub fn change_macros(
        &mut self,
        changes: &[CodeChange],
        password: Option<&str>,
    ) -> Result<String, String> {
        let part = match project_part(&mut self.file.package)? {
            Some(part) => part,
            None => self.start_project()?,
        };
        let project = self.file.package.bytes(&part)?.ok_or(DAMAGED)?;
        let Some(new) = change_code(&project, changes, password)? else {
            return Ok("The code of the macros is as it was.".into());
        };
        self.file.package.set(&part, new);
        let was_signed = self.remove_signature(&part)?;
        let done = changes.iter().map(CodeChange::done).collect::<Vec<_>>();
        let mut done = done.join(" ");
        if was_signed {
            done.push_str(" The digital signature of the macros was removed, because it was for the old code.");
        }
        Ok(done)
    }

    /// A signature is only good for the code that was signed.
    fn remove_signature(&mut self, project: &str) -> Result<bool, String> {
        let package = &mut self.file.package;
        let links = package.relationships(project)?;
        let mut was_signed = false;
        for link in links.iter().filter(|link| is_signature(&link.kind)) {
            package.remove_relationship(project, &link.id)?;
            if !link.external {
                package.remove(&link.target);
            }
            was_signed = true;
        }
        Ok(was_signed)
    }

    /// Adds a project without any code, in which the workbook and each sheet have their module.
    fn start_project(&mut self) -> Result<String, String> {
        let main = self.file.workbook_part.clone();
        let own = self.file.package.content_type(&main)?.unwrap_or_default();
        if !MAIN_TYPES
            .iter()
            .any(|(_, with_macros)| own == *with_macros)
        {
            return Err("This kind of workbook cannot hold macros. Save it as a new file that ends in .xlsm.".into());
        }
        let mut names: Vec<(String, Owner)> = Vec::new();
        let properties = self
            .file
            .workbook
            .root
            .ensure_ordered("workbookPr", WORKBOOK_ORDER);
        let name = code_name(properties.attr("codeName"), &names, || {
            "ThisWorkbook".into()
        });
        properties.set_attr("codeName", &name);
        self.workbook_changed = true;
        names.push((name, Owner::Workbook));
        for sheet in 0..self.file.sheets.len() {
            let fresh = || format!("Sheet{}", sheet + 1);
            if self.file.sheets[sheet].xml.is_some() {
                let xml = self.xml_mut(sheet)?;
                let properties = xml.doc.root.ensure_ordered("sheetPr", ORDER);
                let name = code_name(properties.attr("codeName"), &names, fresh);
                properties.set_attr("codeName", &name);
                names.push((name, Owner::Worksheet));
                continue;
            }
            let part = self.file.sheets[sheet].part.clone();
            let doc = self.file.package.document(&part)?;
            let Some(mut doc) = doc.filter(|doc| doc.root.local() == "chartsheet") else {
                continue;
            };
            if doc.root.child("sheetPr").is_none() {
                let new = element(doc.root.prefix(), "sheetPr");
                doc.root.insert_ordered(new, &["sheetPr", "sheetViews"]);
            }
            let Some(properties) = doc.root.child_mut("sheetPr") else {
                continue;
            };
            let name = code_name(properties.attr("codeName"), &names, fresh);
            properties.set_attr("codeName", &name);
            names.push((name, Owner::Chart));
            self.file.package.set(&part, doc.to_xml());
        }
        let owners: Vec<(&str, Owner)> = names.iter().map(|(n, o)| (&**n, *o)).collect();
        let project = new_project(&owners)?;
        let package = &mut self.file.package;
        package.add_part(PART, PART_TYPE, project)?;
        package.add_relationship(&main, LINK, PART)?;
        Ok(PART.to_owned())
    }
}

/// The name of the module of a sheet or workbook. It keeps the one it has, unless VBA would not
/// take that or something else has it.
fn code_name(own: Option<String>, used: &[(String, Owner)], fresh: impl Fn() -> String) -> String {
    let is_free = |name: &str| used.iter().all(|(n, _)| !n.eq_ignore_ascii_case(name));
    let is_word = |name: &str| {
        name.starts_with(|c: char| c.is_ascii_alphabetic())
            && name.len() <= 31
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    if let Some(own) = own.filter(|name| is_word(name) && is_free(name)) {
        return own;
    }
    let first = fresh();
    if is_free(&first) {
        return first;
    }
    let mut more = (1..).map(|n: u32| format!("{first}_{n}"));
    more.find(|name| is_free(name)).unwrap_or(first)
}
