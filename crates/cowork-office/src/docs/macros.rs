//! The macros of a Word document. They are kept as they are and never run.

use super::document::Docx;

/// How the project belongs to the document, and the parts that only make sense with it.
const PROJECT: &str = "vbaProject";
const RELATED: [&str; 3] = [PROJECT, "keyMapCustomizations", "attachedToolbars"];

const FILE_KINDS: [(&str, &str); 4] = [
    (
        "docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
    ),
    (
        "docm",
        "application/vnd.ms-word.document.macroEnabled.main+xml",
    ),
    (
        "dotx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.template.main+xml",
    ),
    (
        "dotm",
        "application/vnd.ms-word.template.macroEnabledTemplate.main+xml",
    ),
];

impl Docx {
    pub fn has_macros(&self) -> bool {
        let rels = self.package.rels_of(&self.main).iter();
        rels.filter(|r| r.kind == PROJECT && !r.external)
            .any(|r| self.package.has(&r.target))
    }

    /// Takes the macros out, with the shortcuts that ran them, so that the document can be saved
    /// as a .docx.
    pub fn drop_macros(&mut self) -> Result<(), String> {
        if !self.has_macros() {
            return Ok(());
        }
        let main = self.main.clone();
        for part in self.package.unrelate(&main, &RELATED)? {
            // The names of the macros and any signatures belong to the project.
            let own = self.package.rels(&part).to_vec();
            for rel in own.iter().filter(|r| !r.external) {
                self.package.remove(&rel.target)?;
            }
            self.package.remove(&part)?;
        }
        let kind = self.package.type_of(&main).unwrap_or_default();
        let plain = if kind.contains("template") {
            "dotx"
        } else {
            "docx"
        };
        self.set_file_kind(plain).map(drop)
    }

    /// Marks the document as the kind of file that `name` ends with. Word opens no file that says
    /// something else than its name. Returns whether that changed the document.
    pub fn set_file_kind(&mut self, name: &str) -> Result<bool, String> {
        let extension = name.rsplit('.').next().unwrap_or_default().to_lowercase();
        let kind = FILE_KINDS
            .iter()
            .find(|(own, _)| *own == extension)
            .ok_or("Word documents end in .docx, .docm, .dotx, or .dotm.")?
            .1;
        let main = self.main.clone();
        if self.package.type_of(&main).as_deref() == Some(kind) {
            return Ok(false);
        }
        let has_macros = self.has_macros();
        if has_macros != extension.ends_with('m') {
            return Err(if has_macros {
                "This document has macros. Use a name that ends in .docm.".into()
            } else {
                "This document has no macros. Use a name that ends in .docx.".into()
            });
        }
        self.package.set_type(&main, kind)?;
        Ok(true)
    }
}

/// Makes a document that came from an older file fit its new name. Its macros stay behind when
/// files of that kind have none.
pub fn fit_file_kind(bytes: Vec<u8>, name: &str) -> Result<Vec<u8>, String> {
    let mut docx = Docx::open(&bytes)?;
    let has_no_macros = name.to_lowercase().ends_with('x');
    let is_dropped = has_no_macros && docx.has_macros();
    if is_dropped {
        docx.drop_macros()?;
    }
    if docx.set_file_kind(name)? || is_dropped {
        return docx.save();
    }
    Ok(bytes)
}
