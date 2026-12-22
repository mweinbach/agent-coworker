//! Reads the VBA project of a workbook: its modules and their source text.
//!
//! The project is an OLE compound file. Its `dir` stream lists the modules, and each module has a
//! stream with the source text at a known place. Both are packed as [MS-OVBA] describes.

use std::borrow::Cow;

use serde::Deserialize;

use super::code::is_hidden;
use crate::sheets::binary::is_compound_file;
use crate::sheets::package::Package;
use crate::vba::dir::{CONSTANTS, Directory, Entry, PROJECT_NAME, decode};
use crate::vba::listing::{Listed, Listing};
use crate::vba::lock::Lock;
use crate::vba::pack::unpack;
use crate::vba::{DAMAGED, Storage};

/// Text of all modules together, unpacked.
pub(super) const MAX_SOURCE_BYTES: usize = 16 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleKind {
    #[default]
    Standard,
    Class,
    /// The code of the workbook or of one sheet.
    Document,
    Form,
}

impl ModuleKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Standard => "Module",
            Self::Class => "Class",
            Self::Document => "Sheet or workbook",
            Self::Form => "Form",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Module {
    pub name: String,
    pub kind: ModuleKind,
    /// Without the attribute lines that the VBA editor hides.
    pub source: String,
    /// Whether the class can be used by its name, without making an object of it.
    pub is_predeclared: bool,
    /// The member that is used when only the object is named.
    pub default_member: Option<String>,
    /// The member that For Each uses.
    pub enumerator: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Project {
    pub name: String,
    pub modules: Vec<Module>,
    /// The constants for #If that the settings of the project give, as in `a = 1 : b = 2`.
    pub constants: String,
}

/// The macros of an Excel file, or none when it has no macros.
pub fn read_project(bytes: &[u8]) -> Result<Option<Project>, String> {
    match extract_project(bytes)? {
        Some(project) => parse_project(&project),
        None => Ok(None),
    }
}

/// Whether the macro code of an Excel file may be shown and changed.
pub fn read_lock(bytes: &[u8]) -> Result<Lock, String> {
    let project = match extract_project(bytes)? {
        Some(project) => Parts::read(&project)?,
        None => None,
    };
    Ok(project.map_or(Lock::Open, |parts| parts.lock()))
}

/// The file with the project, which is an older workbook itself or a part of a newer one, for
/// [`parse_project`] and [`read_forms`](super::read_forms).
pub fn extract_project(bytes: &[u8]) -> Result<Option<Cow<'_, [u8]>>, String> {
    if is_compound_file(bytes) {
        return Ok(Some(bytes.into()));
    }
    if !bytes.starts_with(b"PK") {
        return Ok(None);
    }
    let mut package = Package::open(bytes)?;
    match project_part(&mut package)? {
        Some(part) => Ok(package.bytes(&part)?.map(Cow::Owned)),
        None => Ok(None),
    }
}

/// Whether a file has macros, without reading them.
pub fn has_project(bytes: &[u8]) -> bool {
    if is_compound_file(bytes) {
        return crate::vba::has_project(bytes);
    }
    bytes.starts_with(b"PK")
        && Package::open(bytes)
            .and_then(|mut p| project_part(&mut p))
            .is_ok_and(|part| part.is_some())
}

/// Whether the app can change a file, which running its macros needs. Older and binary workbooks
/// can only be read.
pub fn is_editable(bytes: &[u8]) -> bool {
    let main = |mut package: Package<'_>| {
        let root = package.relationships("").ok()?;
        let main = root
            .iter()
            .find(|r| r.kind == "officeDocument" && !r.external)?;
        Some(main.target.ends_with(".xml"))
    };
    bytes.starts_with(b"PK") && Package::open(bytes).ok().and_then(main).unwrap_or(false)
}

pub fn project_part(package: &mut Package<'_>) -> Result<Option<String>, String> {
    let root = package.relationships("")?;
    let workbook = root
        .iter()
        .find(|r| r.kind == "officeDocument" && !r.external);
    if let Some(workbook) = workbook {
        let links = package.relationships(&workbook.target)?;
        if let Some(link) = links.iter().find(|r| r.kind == "vbaProject" && !r.external) {
            return Ok(package.contains(&link.target).then(|| link.target.clone()));
        }
    }
    let usual = "xl/vbaProject.bin";
    Ok(package.contains(usual).then(|| usual.to_owned()))
}

/// The parts of a project that say which modules it has.
pub(super) struct Parts {
    pub storage: Storage,
    pub dir: Directory,
    /// The list of kinds is text. Without it, the directory still tells modules from classes.
    pub list: Listing,
}

impl Parts {
    pub fn read(bytes: &[u8]) -> Result<Option<Self>, String> {
        let Some(storage) = Storage::read(bytes)? else {
            return Ok(None);
        };
        let mut left = MAX_SOURCE_BYTES;
        let dir = unpack(storage.stream("VBA/dir").ok_or(DAMAGED)?, &mut left)?;
        let dir = Directory::read(&dir)?;
        let list = storage.stream("PROJECT").unwrap_or_default();
        let list = Listing::read(list, dir.encoding);
        Ok(Some(Self { storage, dir, list }))
    }

    pub fn lock(&self) -> Lock {
        Lock::read(&self.list, self.dir.encoding)
    }

    pub fn kind(&self, entry: &Entry) -> ModuleKind {
        match self.list.kind(&entry.name) {
            _ if !entry.is_class => ModuleKind::Standard,
            Some(Listed::Document) => ModuleKind::Document,
            Some(Listed::Form) => ModuleKind::Form,
            _ => ModuleKind::Class,
        }
    }

    /// The text of a module as it is stored, with the lines that the VBA editor hides. `left` is
    /// how much text all modules together may still give.
    pub fn source(&self, entry: &Entry, left: &mut usize) -> Result<String, String> {
        let bytes = self.storage.stream(&format!("VBA/{}", entry.stream));
        let packed = bytes.and_then(|b| b.get(entry.offset..)).ok_or(DAMAGED)?;
        let mut text = unpack(packed, left)?;
        // Text that did not get smaller is filled up with zeros.
        let end = text.iter().rposition(|b| *b != 0).map_or(0, |at| at + 1);
        text.truncate(end);
        Ok(decode(self.dir.encoding, &text))
    }
}

/// Reads a project on its own, such as the content of `xl/vbaProject.bin`.
pub fn parse_project(bytes: &[u8]) -> Result<Option<Project>, String> {
    let Some(parts) = Parts::read(bytes)? else {
        return Ok(None);
    };
    let mut left = MAX_SOURCE_BYTES;
    let modules = parts.dir.modules().into_iter().map(|entry| {
        let source = parts.source(&entry, &mut left)?;
        Ok(module(&entry.name, parts.kind(&entry), &source))
    });
    Ok(Some(Project {
        name: parts.dir.text(PROJECT_NAME),
        modules: modules.collect::<Result<_, String>>()?,
        constants: parts.dir.text(CONSTANTS),
    }))
}

/// A module from its stored text.
fn module(name: &str, kind: ModuleKind, source: &str) -> Module {
    let hidden = |line: &&str| is_hidden(line);
    let is_predeclared = source.lines().filter(hidden).any(|line| {
        let line = line.to_ascii_lowercase();
        line.contains("vb_predeclaredid") && line.trim_end().ends_with("true")
    });
    // `Attribute Item.VB_UserMemId = 0`
    let member = |id: &str| {
        source.lines().filter(hidden).find_map(|line| {
            let (name, rest) = line.trim()["attribute ".len()..].split_once('.')?;
            let (key, value) = rest.split_once('=')?;
            (key.trim().eq_ignore_ascii_case("vb_usermemid") && value.trim() == id)
                .then(|| name.trim().to_owned())
        })
    };
    let shown: Vec<&str> = source.lines().filter(|line| !hidden(line)).collect();
    Module {
        name: name.to_owned(),
        kind,
        source: shown.join("\n"),
        is_predeclared,
        default_member: member("0"),
        enumerator: member("-4"),
    }
}
