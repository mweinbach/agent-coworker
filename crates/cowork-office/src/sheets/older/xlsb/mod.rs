//! Binary workbooks of Excel 2007 and later as .xlsx.
//!
//! They have the same parts as an .xlsx. Those about cells are lists of binary records here, and the
//! others, such as drawings and charts, are copied.

mod cells;
mod globals;
mod lists;
mod looks;
mod newer;
mod outside;
mod parts;
mod records;
mod rules;
mod sheet;
#[cfg(test)]
pub(super) mod tests;

use std::collections::HashSet;

use self::globals::Globals;
use self::looks::RawLooks;
use self::parts::Copier;
use self::sheet::Shared;
use super::Converted;
use super::book::{Book, Links, SheetKind};
use super::formula::Version;
use crate::sheets::edit::has_signed_macros;
use crate::sheets::package::{Package, Relationship};
use crate::sheets::xlsx::MAX_CELLS;

const MAX_SHEETS: usize = 5_000;
const DAMAGED: &str = "The workbook is damaged and cannot be read.";

pub fn convert(bytes: &[u8], keeps_macros: bool) -> Result<Converted, String> {
    let mut package = Package::open(bytes)?;
    let mut book = Book::new();
    let roots = package.relationships("")?;
    let main = roots
        .iter()
        .find(|r| r.kind == "officeDocument" && !r.external)
        .ok_or("The file has no workbook in it.")?;
    let content = package
        .bytes(&main.target)?
        .ok_or("The file has no workbook in it.")?;
    let connections = package.relationships(&main.target)?;
    let mut globals = Globals::read(&content, &mut book);
    if globals.sheets.len() > MAX_SHEETS {
        return Err(format!("The workbook has more than {MAX_SHEETS} sheets."));
    }
    // The other parts of the workbook that there is one of.
    let mut part = |kind: &str| -> Result<Option<Vec<u8>>, String> {
        match connections.iter().find(|c| c.kind == kind && !c.external) {
            Some(link) => package.bytes(&link.target),
            None => Ok(None),
        }
    };
    let styles = part("styles")?.unwrap_or_default();
    globals.looks = RawLooks::read(&styles, &mut book.looks);
    let strings = part("sharedStrings")?.unwrap_or_default();
    globals.read_strings(&strings, &mut book);
    book.theme = part("theme")?;
    let project = part("vbaProject");
    book.set_macros(project, has_signed_macros(bytes), keeps_macros);
    globals.read_tables(&mut package)?;
    globals.read_outside(&mut package, |id| {
        let link = connections.iter().find(|c| c.id == id && !c.external)?;
        Some(link.target.clone())
    })?;
    globals.links.write_outside(&mut book);
    let mut copier = Copier::new(package);
    copy_rest(&mut copier, &roots, &connections, &mut book)?;
    read_sheets(&mut copier, globals, &connections, &mut book)?;
    book.finish()
}

/// Copies what belongs to the workbook as a whole, such as its title and who wrote answers to notes.
fn copy_rest(
    copier: &mut Copier<'_>,
    roots: &[Relationship],
    connections: &[Relationship],
    book: &mut Book,
) -> Result<(), String> {
    for link in roots.iter().filter(|l| !l.external) {
        let is_about = matches!(
            link.kind.as_str(),
            "core-properties" | "extended-properties" | "custom-properties"
        );
        if is_about && copier.copy(&link.target, book)? {
            book.roots.add(&link.full_kind, &link.target);
        }
    }
    for link in connections.iter().filter(|l| !l.external) {
        match link.kind.as_str() {
            "person" | "customXml" => {
                if copier.copy(&link.target, book)? {
                    book.links.add(&link.full_kind, &link.target);
                }
            }
            "theme" => {
                let mut pictures = Links::default();
                for picture in copier.package.relationships(&link.target)? {
                    if picture.kind == "image"
                        && !picture.external
                        && copier.copy(&picture.target, book)?
                    {
                        pictures.keep(parts::new_link(&picture));
                    }
                }
                book.connect(super::book::THEME, &pictures);
            }
            "connections" => {
                book.note("Connections to data outside of the workbook are left out.");
            }
            _ => {}
        }
    }
    Ok(())
}

fn read_sheets(
    copier: &mut Copier<'_>,
    mut globals: Globals,
    connections: &[Relationship],
    book: &mut Book,
) -> Result<(), String> {
    let entries = std::mem::take(&mut globals.sheets);
    let mut places = Vec::new();
    let mut sheets = Vec::new();
    let mut parts = HashSet::new();
    for entry in entries {
        let link = entry.link.as_ref();
        let link = link.and_then(|id| connections.iter().find(|c| c.id == *id && !c.external));
        let kind = match link.map(|l| l.kind.as_str()) {
            Some("xlMacrosheet" | "xlIntlMacrosheet") => {
                book.note(format!(
                    "The macro sheet \"{}\" is left out. Macros of its kind do not run here.",
                    entry.name
                ));
                None
            }
            Some("chartsheet") => Some(SheetKind::Chart),
            Some("dialogsheet") => {
                book.note(format!(
                    "The dialog sheet \"{}\" is empty now. Newer workbooks do not have such sheets.",
                    entry.name
                ));
                Some(SheetKind::Cells)
            }
            _ => Some(SheetKind::Cells),
        };
        places.push(kind.map(|_| sheets.len()));
        let name = kind.map(|_| entry.name.clone());
        globals.links.sheets.push(name);
        let Some(kind) = kind else { continue };
        let part = link.map(|l| l.target.clone()).unwrap_or_default();
        // Two sheets in one part would be read twice, and a damaged file could have thousands.
        if !part.is_empty() && !parts.insert(part.clone()) {
            return Err(DAMAGED.into());
        }
        if !copier.package.contains(&part) {
            book.note(format!("The sheet \"{}\" could not be read.", entry.name));
        }
        sheets.push((entry, kind, part));
    }
    book.set_windows(std::mem::take(&mut globals.windows), &places);
    let looks: Vec<u32> = (0..globals.looks.formats as u32).collect();
    let mut cells = MAX_CELLS;
    for (entry, kind, part) in &sheets {
        let state = match entry.state {
            1 => Some("hidden"),
            2 => Some("veryHidden"),
            _ => None,
        };
        let mut shared = Shared {
            globals: &globals,
            copier,
            looks: &looks,
            cells: &mut cells,
        };
        sheet::read(part, *kind, &entry.name, state, &mut shared, book)?;
    }
    globals.links.write_names(book, Version::Xlsb, &places);
    Ok(())
}
