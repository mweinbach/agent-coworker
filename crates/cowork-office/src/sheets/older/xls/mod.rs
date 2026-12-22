//! Workbooks of Excel 5 to 2003 as .xlsx.

mod cells;
mod chart;
mod drawing;
mod globals;
mod grid;
mod links;
mod lists;
mod looks;
mod records;
mod rules;
mod sheet;
#[cfg(test)]
mod tests;

use std::io::{Cursor, Read as _};

use self::drawing::Store;
use self::globals::{Globals, Kind};
use self::records::Records;
use self::sheet::Shared;
use super::Converted;
use super::book::Book;
use super::formula::Version;
use crate::sheets::binary::PASSWORD_PROTECTED;
use crate::sheets::xlsx::MAX_CELLS;
use crate::sheets::xml::Element;

const MAX_BYTES: u64 = 512 << 20;
const MAX_SHEETS: usize = 5_000;

type Container<'a> = cfb::CompoundFile<Cursor<&'a [u8]>>;

fn stream(file: &mut Container<'_>, name: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let stream = file.open_stream(name).ok()?;
    stream.take(MAX_BYTES).read_to_end(&mut out).ok()?;
    Some(out)
}

pub fn convert(bytes: &[u8], keeps_macros: bool) -> Result<Converted, String> {
    let damaged = |_| "The workbook is damaged and cannot be read.".to_owned();
    let mut file = Container::open(Cursor::new(bytes)).map_err(damaged)?;
    if file.is_stream("/EncryptedPackage") {
        return Err(PASSWORD_PROTECTED.into());
    }
    // Files for Excel 95 and 97 at once have both.
    let main = stream(&mut file, "/Workbook")
        .or_else(|| stream(&mut file, "/Book"))
        .ok_or("The file has no workbook in it.")?;
    let globals = Globals::read(&main)?;
    let mut book = Book::new();
    book.set_macros(crate::vba::extract_project(bytes), keeps_macros);
    build(&main, globals, &mut book)?;
    book.finish()
}

fn build(main: &[u8], mut globals: Globals, book: &mut Book) -> Result<(), String> {
    if globals.sheets.len() > MAX_SHEETS {
        return Err(format!("The workbook has more than {MAX_SHEETS} sheets."));
    }
    let version = if globals.text.is_old() {
        Version::Old
    } else {
        Version::Xls
    };
    let looks = globals.looks.build(&mut book.looks);
    let mut places = Vec::new();
    let mut pictures = Store::default();
    let mut count = 0;
    for entry in &globals.sheets {
        let is_kept = matches!(entry.kind, Kind::Cells | Kind::Chart);
        places.push(is_kept.then_some(count));
        count += usize::from(is_kept);
        let name = is_kept.then(|| entry.name.clone());
        globals.links.sheets.push(name);
        if entry.kind == Kind::Macros {
            book.note(format!(
                "The macro sheet \"{}\" is left out. Macros of its kind do not run here.",
                entry.name
            ));
        }
    }
    write_settings(&mut globals, &places, book);
    globals.links.write_outside(book);
    let mut cells = MAX_CELLS;
    let mut left = main.len();
    let entries = std::mem::take(&mut globals.sheets);
    book.strings = std::mem::take(&mut globals.strings);
    for (index, entry) in entries.iter().enumerate() {
        if !matches!(entry.kind, Kind::Cells | Kind::Chart) {
            continue;
        }
        crate::progress::add(0)?;
        let state = [None, Some("hidden"), Some("veryHidden"), None][usize::from(entry.state)];
        let mut shared = Shared {
            globals: &globals,
            stream: main,
            pictures: &mut pictures,
            version,
            looks: &looks,
            cells: &mut cells,
            bytes: &mut left,
        };
        let records = Records::at(main, entry.place);
        if entry.kind == Kind::Chart {
            sheet::read_chart(records, &entry.name, state, &mut shared, book)?;
        } else {
            sheet::read(records, index, &entry.name, state, &mut shared, book)?;
        }
    }
    globals.links.write_names(book, version, &places);
    if globals.has_pivots {
        book.note("Pivot tables are now ordinary cells with the values they had.");
    }
    Ok(())
}

fn write_settings(globals: &mut Globals, places: &[Option<usize>], book: &mut Book) {
    for (name, value) in &globals.properties {
        book.properties.set_attr(name, value);
    }
    book.theme = globals.theme.take();
    if !globals.is_exact {
        book.precision = Some("0");
    }
    book.windows = globals.windows.len();
    let mut views = Element::new("bookViews");
    for mut view in std::mem::take(&mut globals.windows) {
        for name in ["firstSheet", "activeTab"] {
            let old = view.index(name).unwrap_or(0);
            // A sheet that is left out gives its place to the one after it.
            let new = places.iter().skip(old).flatten().next().copied();
            match new.unwrap_or(0) {
                0 => view.remove_attr(name),
                new => view.set_attr(name, &new.to_string()),
            }
        }
        views.push(view);
    }
    if !views.children.is_empty() {
        book.settings.push(views);
    }
    book.settings.extend(globals.sharing.take());
    book.settings.extend(globals.protection.take());
}
