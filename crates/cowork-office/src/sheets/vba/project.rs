//! Reads the VBA project of a workbook: its modules and their source text.
//!
//! The project is an OLE compound file. Its `dir` stream lists the modules, and each module has a
//! stream with the source text at a known place. Both are packed as [MS-OVBA] describes.

use std::borrow::Cow;
use std::io::{Cursor, Read};

use encoding_rs::Encoding;

use crate::sheets::binary::is_compound_file;
use crate::sheets::package::Package;

const MAX_PROJECT_BYTES: usize = 32 << 20;
const MAX_STREAM_BYTES: u64 = 16 << 20;
/// Text of all modules together, unpacked.
const MAX_SOURCE_BYTES: usize = 16 << 20;
const MAX_MODULES: usize = 2_000;
const MAX_ENTRIES: usize = 20_000;
/// A packed chunk holds this much text at most.
const CHUNK: usize = 4096;
const DAMAGED: &str = "The macros in this file are damaged and cannot be read.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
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

/// The project inside an Excel file, for [`parse_project`] and
/// [`read_forms`](super::read_forms).
pub fn extract_project(bytes: &[u8]) -> Result<Option<Cow<'_, [u8]>>, String> {
    if is_compound_file(bytes) {
        return Ok(Some(bytes.into()));
    }
    if !bytes.starts_with(b"PK") {
        return Ok(None);
    }
    let mut package = Package::open(bytes)?;
    let Some(part) = project_part(&mut package)? else {
        return Ok(None);
    };
    Ok(package.bytes(&part)?.map(Cow::Owned))
}

/// Whether a file has macros, without reading them.
pub fn has_project(bytes: &[u8]) -> bool {
    if is_compound_file(bytes) {
        return cfb::CompoundFile::open(Cursor::new(bytes))
            .is_ok_and(|mut file| find_storage(&mut file).is_some());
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

fn project_part(package: &mut Package<'_>) -> Result<Option<String>, String> {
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

pub(super) type Compound<'a> = cfb::CompoundFile<Cursor<&'a [u8]>>;

/// The storage that has the module streams.
pub(super) fn find_storage(file: &mut Compound<'_>) -> Option<std::path::PathBuf> {
    let found = file
        .walk()
        .take(MAX_ENTRIES)
        .find(|e| e.is_stream() && e.name().eq_ignore_ascii_case("dir"))?;
    let storage = found.path().parent()?.to_path_buf();
    storage
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("VBA"))
        .then_some(storage)
}

fn stream(file: &mut Compound<'_>, path: &std::path::Path) -> Result<Vec<u8>, String> {
    let stream = file.open_stream(path).map_err(|_| DAMAGED)?;
    if stream.len() > MAX_STREAM_BYTES {
        return Err("The macros in this file are too large to read.".into());
    }
    let mut bytes = Vec::new();
    stream
        .take(MAX_STREAM_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|_| DAMAGED)?;
    Ok(bytes)
}

pub(super) fn open(bytes: &[u8]) -> Result<Compound<'_>, String> {
    if bytes.len() > MAX_PROJECT_BYTES.max(crate::zip_guard::MAX_OOXML_ENTRY_BYTES) {
        return Err("The macros in this file are too large to read.".into());
    }
    cfb::CompoundFile::open(Cursor::new(bytes)).map_err(|_| DAMAGED.into())
}

/// The encoding of the names and texts of a project. `storage` is the one with the modules.
pub(super) fn encoding(
    file: &mut Compound<'_>,
    storage: &std::path::Path,
) -> Result<&'static Encoding, String> {
    let dir = stream(file, &storage.join("dir"))?;
    let mut left = MAX_SOURCE_BYTES;
    let dir = unpack(&dir, &mut left)?;
    Ok(Directory::read(&dir)?.encoding)
}

/// Reads a project on its own, such as the content of `xl/vbaProject.bin`.
pub fn parse_project(bytes: &[u8]) -> Result<Option<Project>, String> {
    let mut file = open(bytes)?;
    let Some(storage) = find_storage(&mut file) else {
        return Ok(None);
    };
    let mut left = MAX_SOURCE_BYTES;
    let dir = unpack(&stream(&mut file, &storage.join("dir"))?, &mut left)?;
    let dir = Directory::read(&dir)?;
    // The list of kinds is text. Without it, the directory still tells modules from classes.
    let kinds = storage
        .parent()
        .map(|p| p.join("PROJECT"))
        .and_then(|p| stream(&mut file, &p).ok())
        .map(|text| decode(dir.encoding, &text))
        .unwrap_or_default();
    let mut modules = Vec::new();
    for entry in &dir.modules {
        let bytes = stream(&mut file, &storage.join(&entry.stream))?;
        let packed = bytes.get(entry.offset..).ok_or(DAMAGED)?;
        let source = decode(dir.encoding, &unpack(packed, &mut left)?);
        modules.push(entry.module(&source, &kinds));
    }
    Ok(Some(Project {
        name: dir.name,
        modules,
        constants: dir.constants,
    }))
}

fn decode(encoding: &'static Encoding, bytes: &[u8]) -> String {
    encoding.decode_without_bom_handling(bytes).0.into_owned()
}

fn encoding_of(code_page: u16) -> &'static Encoding {
    let label = match code_page {
        874 => "windows-874",
        932 => "shift_jis",
        936 | 54936 => "gb18030",
        949 => "euc-kr",
        950 => "big5",
        10000 => "macintosh",
        65001 => "utf-8",
        1250..=1258 => return windows(code_page),
        _ => "windows-1252",
    };
    Encoding::for_label(label.as_bytes()).unwrap_or(encoding_rs::WINDOWS_1252)
}

fn windows(code_page: u16) -> &'static Encoding {
    Encoding::for_label(format!("windows-{code_page}").as_bytes())
        .unwrap_or(encoding_rs::WINDOWS_1252)
}

struct Entry {
    name: String,
    stream: String,
    offset: usize,
    is_class: bool,
}

impl Entry {
    fn module(&self, source: &str, kinds: &str) -> Module {
        let named = |word: &str| {
            kinds.lines().any(|line| {
                line.split_once('=').is_some_and(|(key, value)| {
                    let value = value.split('/').next().unwrap_or_default().trim();
                    key.trim().eq_ignore_ascii_case(word) && value.eq_ignore_ascii_case(&self.name)
                })
            })
        };
        let kind = if !self.is_class {
            ModuleKind::Standard
        } else if named("Document") {
            ModuleKind::Document
        } else if named("BaseClass") {
            ModuleKind::Form
        } else {
            ModuleKind::Class
        };
        let hidden = |line: &&str| {
            let line = line.trim_start().to_ascii_lowercase();
            line.starts_with("attribute ") && line.contains('=') && line.contains("vb_")
        };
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
            name: self.name.clone(),
            kind,
            source: shown.join("\n"),
            is_predeclared,
            default_member: member("0"),
            enumerator: member("-4"),
        }
    }
}

struct Directory {
    name: String,
    constants: String,
    encoding: &'static Encoding,
    modules: Vec<Entry>,
}

impl Directory {
    fn read(bytes: &[u8]) -> Result<Self, String> {
        let mut dir = Self {
            name: String::new(),
            constants: String::new(),
            encoding: encoding_rs::WINDOWS_1252,
            modules: Vec::new(),
        };
        let mut rest = bytes;
        while let Some((head, tail)) = rest.split_first_chunk::<6>() {
            let id = u16::from_le_bytes([head[0], head[1]]);
            let size = u32::from_le_bytes([head[2], head[3], head[4], head[5]]);
            // The version says it has four bytes and has six.
            let size = if id == 0x0009 { 6 } else { size as usize };
            let data = tail.get(..size).ok_or(DAMAGED)?;
            rest = &tail[size..];
            let utf16 = || encoding_rs::UTF_16LE.decode_without_bom_handling(data).0;
            match (id, dir.modules.last_mut()) {
                (0x0003, _) if size >= 2 => {
                    dir.encoding = encoding_of(u16::from_le_bytes([data[0], data[1]]));
                }
                (0x0004, _) => dir.name = decode(dir.encoding, data),
                (0x000C, _) => dir.constants = decode(dir.encoding, data),
                (0x0019, _) => {
                    if dir.modules.len() >= MAX_MODULES {
                        return Err("The file has too many macro modules.".into());
                    }
                    let name = decode(dir.encoding, data);
                    dir.modules.push(Entry {
                        stream: name.clone(),
                        name,
                        offset: 0,
                        is_class: false,
                    });
                }
                (0x0047, Some(module)) => module.name = utf16().into_owned(),
                (0x001A, Some(module)) => module.stream = decode(dir.encoding, data),
                (0x0032, Some(module)) => module.stream = utf16().into_owned(),
                (0x0031, Some(module)) if size >= 4 => {
                    let offset = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
                    module.offset = offset as usize;
                }
                (0x0022, Some(module)) => module.is_class = true,
                _ => {}
            }
        }
        Ok(dir)
    }
}

/// Unpacks a stream. `left` is how much text all streams together may still give.
fn unpack(bytes: &[u8], left: &mut usize) -> Result<Vec<u8>, String> {
    let Some((1, mut rest)) = bytes.split_first().map(|(first, rest)| (*first, rest)) else {
        return Err(DAMAGED.into());
    };
    let mut out = Vec::new();
    while let Some((head, tail)) = rest.split_first_chunk::<2>() {
        let head = u16::from_le_bytes(*head);
        if head >> 12 & 7 != 3 {
            break;
        }
        // The size counts from the head on, and the last chunk of a cut file is short.
        let size = (usize::from(head & 0x0FFF) + 1).min(tail.len());
        let (chunk, next) = tail.split_at(size);
        let start = out.len();
        if head >> 15 == 0 {
            out.extend_from_slice(&chunk[..chunk.len().min(CHUNK)]);
        } else {
            unpack_chunk(chunk, &mut out)?;
        }
        *left = left
            .checked_sub(out.len() - start)
            .ok_or("The macros in this file are too large to read.")?;
        rest = next;
    }
    Ok(out)
}

fn unpack_chunk(chunk: &[u8], out: &mut Vec<u8>) -> Result<(), String> {
    let start = out.len();
    let mut at = 0;
    while let Some(&flags) = chunk.get(at) {
        at += 1;
        for bit in 0..8 {
            if at >= chunk.len() {
                return Ok(());
            }
            let done = out.len() - start;
            if flags >> bit & 1 == 0 {
                if done >= CHUNK {
                    return Err(DAMAGED.into());
                }
                out.push(chunk[at]);
                at += 1;
                continue;
            }
            let token = chunk.get(at..at + 2).ok_or(DAMAGED)?;
            let token = u16::from_le_bytes([token[0], token[1]]);
            at += 2;
            // More of the bits are for the distance the further the chunk has come.
            let mut distance_bits = 4;
            while (1usize << distance_bits) < done {
                distance_bits += 1;
            }
            let length = usize::from(token & (0xFFFF >> distance_bits)) + 3;
            let distance = usize::from(token >> (16 - distance_bits)) + 1;
            if distance > done || done + length > CHUNK {
                return Err(DAMAGED.into());
            }
            for _ in 0..length {
                out.push(out[out.len() - distance]);
            }
        }
    }
    Ok(())
}
