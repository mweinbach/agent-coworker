//! Makes a VBA project and a workbook that holds it, for tests and for the scenes of the app.

use std::io::{Cursor, Write as _};
use std::path::Path;

use super::designer::{Form, write_form};
use super::project::ModuleKind;
use crate::sheets::package::Package;

const PART: &str = "xl/vbaProject.bin";

fn record(out: &mut Vec<u8>, id: u16, data: &[u8]) {
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
}

/// Packs text without looking for repeats, which every reader accepts.
fn pack(bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![1];
    for chunk in bytes.chunks(3600) {
        let mut packed = Vec::new();
        for group in chunk.chunks(8) {
            packed.push(0);
            packed.extend_from_slice(group);
        }
        out.extend_from_slice(&(0xB000 | (packed.len() as u16 - 1)).to_le_bytes());
        out.extend(packed);
    }
    out
}

/// The bytes of a project with these modules: name, kind, and source text.
pub fn project_bytes(modules: &[(&str, ModuleKind, &str)]) -> std::io::Result<Vec<u8>> {
    project_bytes_and_forms(modules, &[])
}

/// A project with modules and forms. The code of a form is the module of [`ModuleKind::Form`] with
/// its name.
pub fn project_bytes_and_forms(
    modules: &[(&str, ModuleKind, &str)],
    forms: &[Form],
) -> std::io::Result<Vec<u8>> {
    let mut dir = Vec::new();
    record(&mut dir, 0x0003, &1252u16.to_le_bytes());
    record(&mut dir, 0x0004, b"VBAProject");
    dir.extend_from_slice(&[9, 0, 4, 0, 0, 0, 1, 0, 0, 0, 1, 0]);
    let mut list = String::new();
    let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new()))?;
    file.create_storage("/VBA")?;
    for (name, kind, source) in modules {
        let (_, _, key) = [
            (ModuleKind::Standard, 0x21, "Module"),
            (ModuleKind::Class, 0x22, "Class"),
            (ModuleKind::Document, 0x22, "Document"),
            (ModuleKind::Form, 0x22, "BaseClass"),
        ]
        .into_iter()
        .find(|k| k.0 == *kind)
        .unwrap_or((*kind, 0x21, "Module"));
        list.push_str(&format!("{key}={name}\r\n"));
        record(&mut dir, 0x0019, name.as_bytes());
        record(&mut dir, 0x001A, name.as_bytes());
        record(&mut dir, 0x0031, &0u32.to_le_bytes());
        let is_class = *kind != ModuleKind::Standard;
        record(&mut dir, if is_class { 0x22 } else { 0x21 }, &[]);
        record(&mut dir, 0x002B, &[]);
        // Code can use a form by its name without making one first.
        let predeclared = match kind {
            ModuleKind::Form => "Attribute VB_PredeclaredId = True\r\n",
            _ => "",
        };
        let text = format!(
            "Attribute VB_Name = \"{name}\"\r\n{predeclared}{}",
            source.replace('\n', "\r\n")
        );
        file.create_stream(format!("/VBA/{name}"))?
            .write_all(&pack(encoding_rs::WINDOWS_1252.encode(&text).0.as_ref()))?;
    }
    record(&mut dir, 0x0010, &[]);
    file.create_stream("/VBA/dir")?.write_all(&pack(&dir))?;
    file.create_stream("/PROJECT")?.write_all(list.as_bytes())?;
    for form in forms {
        write_form(&mut file, Path::new("/"), form)?;
    }
    file.flush()?;
    Ok(file.into_inner().into_inner())
}

/// Turns an .xlsx into an .xlsm with these modules.
pub fn with_macros(xlsx: &[u8], modules: &[(&str, ModuleKind, &str)]) -> Result<Vec<u8>, String> {
    with_macros_and_forms(xlsx, modules, &[])
}

/// Turns an .xlsx into an .xlsm with these modules and forms.
pub fn with_macros_and_forms(
    xlsx: &[u8],
    modules: &[(&str, ModuleKind, &str)],
    forms: &[Form],
) -> Result<Vec<u8>, String> {
    let mut package = Package::open(xlsx)?;
    let project = project_bytes_and_forms(modules, forms).map_err(|e| e.to_string())?;
    package.add_part(PART, "application/vnd.ms-office.vbaProject", project)?;
    let kind = "http://schemas.microsoft.com/office/2006/relationships/vbaProject";
    package.add_relationship("xl/workbook.xml", kind, PART)?;
    let main = "application/vnd.ms-excel.sheet.macroEnabled.main+xml";
    package.set_content_type("xl/workbook.xml", main)?;
    package.save()
}
