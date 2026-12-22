//! Changes the code of a project: the text of its modules, and which modules there are.
//!
//! Only the text of the modules is written. The compiled code that Office keeps beside it is left
//! out, as [MS-OVBA] 2.3.4.1 asks of other programs, and Office makes it again. Everything else,
//! such as references, forms, and the protection, stays as it is.

mod attributes;
mod create;

use serde::Deserialize;

pub use self::attributes::is_hidden;
pub use self::create::{Owner, new_project};

use self::attributes::{merge, shown};
use super::parser;
use super::project::{MAX_SOURCE_BYTES, Module, ModuleKind, Parts, parse_project};
use crate::vba::DAMAGED;
use crate::vba::dir::{Entry, PROJECT_NAME, REFERENCE_NAME};
use crate::vba::listing::Listed;
use crate::vba::pack::pack;

/// What VBA takes in one line, and in one module.
const MAX_LINE: usize = 1_023;
const MAX_LINES: usize = 65_534;
const MAX_NAME: usize = 31;
/// Says that there is no compiled code.
const NOT_COMPILED: [u8; 7] = [0xCC, 0x61, 0xFF, 0xFF, 0, 0, 0];

/// One change to the code of a project.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum CodeChange {
    /// Gives a module new text, without the lines that the VBA editor hides.
    Set {
        module: String,
        code: String,
    },
    /// Changes a piece of text that is in a module once.
    Replace {
        module: String,
        find: String,
        replace: String,
    },
    /// Adds a plain module or a class.
    Add {
        name: String,
        #[serde(default)]
        kind: ModuleKind,
        #[serde(default)]
        code: String,
    },
    Rename {
        module: String,
        name: String,
    },
    Remove {
        module: String,
    },
}

impl CodeChange {
    /// What it did, for the report.
    pub fn done(&self) -> String {
        match self {
            Self::Set { module, .. } | Self::Replace { module, .. } => {
                format!("Changed the code of {module}.")
            }
            Self::Add { name, .. } => format!("Added the module {name}."),
            Self::Rename { module, name } => format!("Renamed the module {module} to {name}."),
            Self::Remove { module } => format!("Deleted the module {module}."),
        }
    }
}

/// Changes the code of a `vbaProject.bin`. None when nothing is different afterwards. A project
/// that is protected needs its password.
pub fn change_code(
    project: &[u8],
    changes: &[CodeChange],
    password: Option<&str>,
) -> Result<Option<Vec<u8>>, String> {
    let parts = Parts::read(project)?.ok_or(DAMAGED)?;
    if let Some(reason) = parts.lock().refusal(password) {
        return Err(reason);
    }
    let mut coder = Coder::new(parts)?;
    for change in changes {
        coder.apply(change)?;
    }
    if !coder.is_changed {
        return Ok(None);
    }
    let new = coder.write()?;
    // Macros that cannot be read back must not replace those that can.
    parse_project(&new)?;
    Ok(Some(new))
}

/// The first mistake in the text of a module that keeps it from running here, with its line.
/// `constants` are those of the [project](super::Project).
pub fn check_code(kind: ModuleKind, code: &str, constants: &str) -> Option<(u32, String)> {
    let module = Module {
        name: "Module".into(),
        kind,
        source: code.to_owned(),
        ..Module::default()
    };
    let problem = parser::parse(&module, constants).err()?;
    Some((problem.line, problem.text))
}

struct Coder {
    parts: Parts,
    is_changed: bool,
    /// How much text all modules together may still have.
    left: usize,
}

fn stream(entry: &Entry) -> String {
    format!("VBA/{}", entry.stream)
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

impl Coder {
    /// Takes the compiled code away from every module, so that only text is left.
    fn new(mut parts: Parts) -> Result<Self, String> {
        for entry in parts.dir.modules() {
            let path = stream(&entry);
            let own = parts.storage.stream(&path);
            let text = own.and_then(|b| b.get(entry.offset..)).ok_or(DAMAGED)?;
            let text = text.to_vec();
            parts.storage.set(&path, text);
        }
        parts.dir.forget_offsets();
        Ok(Self {
            parts,
            is_changed: false,
            left: MAX_SOURCE_BYTES,
        })
    }

    fn write(mut self) -> Result<Vec<u8>, String> {
        let Parts { storage, dir, list } = &mut self.parts;
        storage.remove_where(|path| {
            let name = path.strip_prefix("VBA/").unwrap_or_default();
            name.get(..6)
                .is_some_and(|n| n.eq_ignore_ascii_case("__SRP_"))
        });
        storage.set("VBA/_VBA_PROJECT", NOT_COMPILED.to_vec());
        storage.set("VBA/dir", pack(&dir.write()));
        storage.set("PROJECT", list.write());
        storage.set("PROJECTwm", dir.write_names()?);
        storage.write()
    }

    fn find(&self, module: &str) -> Result<(usize, Entry), String> {
        let mut all = self.parts.dir.modules().into_iter().enumerate();
        all.find(|(_, entry)| same(&entry.name, module))
            .ok_or_else(|| format!("There is no module named “{module}”."))
    }

    fn apply(&mut self, change: &CodeChange) -> Result<(), String> {
        match change {
            CodeChange::Set { module, code } => self.set(module, code),
            CodeChange::Replace {
                module,
                find,
                replace,
            } => self.replace(module, find, replace),
            CodeChange::Add { name, kind, code } => self.add(name, *kind, code),
            CodeChange::Rename { module, name } => self.rename(module, name),
            CodeChange::Remove { module } => self.remove(module),
        }
    }

    /// Writes the whole text of a module, with the hidden lines.
    fn store(&mut self, path: &str, source: &str) -> Result<(), String> {
        let dir = &self.parts.dir;
        let too_long = || "The macros would be too long.".to_owned();
        // Lines are counted as the person sees them.
        let lines = source.lines().filter(|line| !is_hidden(line));
        for (at, line) in (1..).zip(lines) {
            if at > MAX_LINES {
                return Err(format!("A module can have {MAX_LINES} lines."));
            }
            if line.chars().count() > MAX_LINE {
                return Err(format!(
                    "Line {at} is too long. VBA allows {MAX_LINE} characters in a line."
                ));
            }
            let lost = dir
                .encode(line)
                .err()
                .or(line.contains('\0').then_some('\0'));
            if let Some(lost) = lost {
                return Err(format!(
                    "Line {at} has the character “{}”, which the macros in this file cannot store. In VBA, ChrW({}) gives it.",
                    lost.escape_debug(),
                    lost as u32,
                ));
            }
        }
        let bytes = dir.encode(source).map_err(|_| too_long())?;
        self.left = self.left.checked_sub(bytes.len()).ok_or_else(too_long)?;
        self.parts.storage.set(path, pack(&bytes));
        self.is_changed = true;
        Ok(())
    }

    fn set(&mut self, module: &str, code: &str) -> Result<(), String> {
        let (_, entry) = self.find(module)?;
        let old = self.parts.source(&entry, &mut self.left)?;
        let text = |source: &str| shown(source).trim_end_matches('\n').to_owned();
        if text(&old) == text(code) {
            return Ok(());
        }
        self.store(&stream(&entry), &merge(&old, code))
    }

    fn replace(&mut self, module: &str, find: &str, with: &str) -> Result<(), String> {
        let (_, entry) = self.find(module)?;
        let code = shown(&self.parts.source(&entry, &mut self.left)?);
        let find = find.replace("\r\n", "\n");
        let count = match find.is_empty() {
            true => 0,
            false => code.matches(&find).count(),
        };
        if count != 1 {
            return Err(format!(
                "The text to replace is in “{}” {count} times. It has to be there exactly once.",
                entry.name
            ));
        }
        self.set(module, &code.replacen(&find, with, 1))
    }

    fn add(&mut self, name: &str, kind: ModuleKind, code: &str) -> Result<(), String> {
        let is_class = match kind {
            ModuleKind::Standard => false,
            ModuleKind::Class => true,
            ModuleKind::Document | ModuleKind::Form => {
                return Err("Only modules and classes can be added.".into());
            }
        };
        let name = self.free_name(name, None)?;
        let stream = self.free_stream(&name, "");
        self.parts.dir.add(&name, &stream, is_class)?;
        let kind = if is_class {
            Listed::Class
        } else {
            Listed::Module
        };
        let short = self.parts.dir.encode(&name).unwrap_or_default();
        self.parts.list.add(&short, kind);
        self.store(
            &format!("VBA/{stream}"),
            &attributes::new(&name, is_class, code),
        )
    }

    fn rename(&mut self, module: &str, name: &str) -> Result<(), String> {
        let (at, entry) = self.find(module)?;
        match self.parts.kind(&entry) {
            ModuleKind::Document => {
                return Err(format!(
                    "“{}” belongs to the workbook or a sheet and cannot be renamed here.",
                    entry.name
                ));
            }
            ModuleKind::Form => {
                return Err(format!(
                    "“{}” is a form. Rename it in the VBA editor of Excel.",
                    entry.name
                ));
            }
            ModuleKind::Standard | ModuleKind::Class => {}
        }
        if entry.name == name.trim() {
            return Ok(());
        }
        let name = self.free_name(name, Some(&entry.name))?;
        let source = self.parts.source(&entry, &mut self.left)?;
        let new = self.free_stream(&name, &entry.stream);
        self.parts.dir.rename(at, &name, &new)?;
        let short = self.parts.dir.encode(&name).unwrap_or_default();
        self.parts.list.rename(&entry.name, &short);
        let path = format!("VBA/{new}");
        self.parts.storage.rename(&stream(&entry), &path);
        self.store(&path, &attributes::renamed(&source, &name))
    }

    fn remove(&mut self, module: &str) -> Result<(), String> {
        let (at, entry) = self.find(module)?;
        let kind = self.parts.kind(&entry);
        if kind == ModuleKind::Document {
            return Err(format!(
                "“{}” belongs to the workbook or a sheet and cannot be deleted. Its code can be emptied.",
                entry.name
            ));
        }
        self.parts.dir.remove(at)?;
        self.parts.list.remove(&entry.name);
        self.parts.storage.remove(&stream(&entry));
        if kind == ModuleKind::Form {
            // Its design is a storage of its own.
            self.parts.storage.remove(&entry.name);
        }
        self.is_changed = true;
        Ok(())
    }

    /// The name of a new or renamed module, when VBA allows it.
    fn free_name(&self, name: &str, old: Option<&str>) -> Result<String, String> {
        let name = name.trim();
        let is_word = name.starts_with(char::is_alphabetic)
            && name.chars().all(|c| c.is_alphanumeric() || c == '_');
        if !is_word {
            return Err(format!(
                "“{name}” cannot be the name of a module. Start with a letter, and use only letters, digits, and underscores."
            ));
        }
        if name.encode_utf16().count() > MAX_NAME {
            return Err(format!(
                "The name of a module can have {MAX_NAME} characters."
            ));
        }
        let dir = &self.parts.dir;
        let is_reserved = |word: &&str| word.eq_ignore_ascii_case(name);
        if RESERVED.iter().any(is_reserved) {
            return Err(format!("“{name}” is a word of VBA. Choose another name."));
        }
        let modules = dir.modules().into_iter().map(|entry| entry.name);
        let others = modules.filter(|own| old.is_none_or(|old| !same(own, old)));
        let libraries = dir.texts(REFERENCE_NAME);
        let taken = others.chain([dir.text(PROJECT_NAME)]).chain(libraries);
        if taken.into_iter().any(|own| same(&own, name)) {
            return Err(format!(
                "The name “{name}” is already in use. Choose another name."
            ));
        }
        Ok(name.to_owned())
    }

    /// The stream for a module, which has the name of the module unless that is in use.
    fn free_stream(&self, name: &str, old: &str) -> String {
        let is_free = |stream: &str| {
            same(stream, old)
                || self
                    .parts
                    .storage
                    .stream(&format!("VBA/{stream}"))
                    .is_none()
        };
        if is_free(name) {
            return name.to_owned();
        }
        let short: String = name.chars().take(MAX_NAME - 5).collect();
        let mut names = (1..).map(|n: u32| format!("{short}{n}"));
        names.find(|name| is_free(name)).unwrap_or(short)
    }
}

/// Whether a procedure or a variable cannot have this name. The VBA editor takes some words that it
/// does not take for modules, and brackets make a name of any word.
pub(super) fn is_keyword(word: &str) -> bool {
    let is_word = |own: &&str| own.eq_ignore_ascii_case(word);
    RESERVED.iter().any(is_word) && !["Any", "Date"].iter().any(is_word)
}

/// Words that cannot name a module.
const RESERVED: [&str; 74] = [
    "And",
    "Any",
    "As",
    "Boolean",
    "ByRef",
    "Byte",
    "ByVal",
    "Call",
    "Case",
    "Close",
    "Const",
    "Currency",
    "Date",
    "Declare",
    "Dim",
    "Do",
    "Double",
    "Each",
    "Else",
    "ElseIf",
    "Empty",
    "End",
    "Enum",
    "Eqv",
    "Erase",
    "Event",
    "Exit",
    "False",
    "For",
    "Friend",
    "Function",
    "Get",
    "Global",
    "GoSub",
    "GoTo",
    "If",
    "Imp",
    "Implements",
    "In",
    "Integer",
    "Is",
    "Let",
    "Like",
    "Long",
    "Loop",
    "Me",
    "Mod",
    "New",
    "Next",
    "Not",
    "Nothing",
    "Null",
    "On",
    "Open",
    "Option",
    "Optional",
    "Or",
    "ParamArray",
    "Preserve",
    "Print",
    "Private",
    "Public",
    "ReDim",
    "Resume",
    "Select",
    "Set",
    "Single",
    "Static",
    "Stop",
    "String",
    "Sub",
    "Then",
    "To",
    "True",
];
