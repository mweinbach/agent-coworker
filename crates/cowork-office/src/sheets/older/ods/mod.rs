//! OpenDocument spreadsheets as .xlsx.
//!
//! The tables of the file are read one row at a time, so that a large one needs little memory.

mod chart;
mod drawing;
mod formats;
mod formulas;
mod grid;
mod lists;
mod looks;
mod outside;
mod page;
mod rows;
mod rules;
mod sheet;
mod styles;
#[cfg(test)]
mod tests;
mod text;
mod values;
mod views;

use std::collections::{HashMap, HashSet};

use quick_xml::events::Event;
use quick_xml::name::QName;

use self::drawing::Media;
use self::formulas::{Formulas, outside_name};
use self::lists::Range;
use self::looks::Looks;
use self::outside::Copy;
use self::sheet::{Table, protection};
use self::styles::Styles;
use self::views::Views;
use super::PASSWORD_PROTECTED;
use super::book::Book;
use super::{Converted, book::Links};
use crate::sheets::edit::check_sheet_name;
use crate::sheets::package::Package;
use crate::sheets::xlsx::MAX_CELLS;
use crate::sheets::xml::{Document, Element};

const MAX_SHEETS: usize = 5_000;
/// Steps that all rows together may take, so that a small file cannot keep the app busy.
const MAX_STEPS: usize = 400_000_000;
const MAX_VALIDATIONS: usize = 60_000;

pub fn is_ods(package: &mut Package<'_>) -> bool {
    package.contains("content.xml") && !package.contains("[Content_Types].xml")
}

/// What is known while the file is read.
struct Reader<'r, 'p> {
    package: &'r mut Package<'p>,
    book: &'r mut Book,
    styles: Styles,
    looks: Looks,
    formulas: Formulas,
    views: Views,
    media: Media,
    /// The names of the sheets in the new workbook.
    names: Vec<String>,
    ranges: Vec<Range>,
    validations: HashMap<String, Element>,
    /// Names that the new workbook has already.
    taken: HashSet<String>,
    /// The number of each text on the list that cells share.
    strings: HashMap<String, u32>,
    date1904: bool,
    bars: usize,
    /// Cells and steps that are left.
    left: usize,
    steps: usize,
}

pub fn convert(bytes: &[u8]) -> Result<Converted, String> {
    let mut package = Package::open(bytes)?;
    if let Some(manifest) = package.document("META-INF/manifest.xml")? {
        let mut encrypted = false;
        manifest
            .root
            .walk(&mut |e| encrypted |= e.local() == "encryption-data");
        if encrypted {
            return Err(PASSWORD_PROTECTED.to_owned());
        }
    }
    package.expect_cells();
    let content = package
        .text("content.xml")?
        .ok_or("The file has no spreadsheet in it.")?;
    let mut styles = Styles::default();
    if let Some(own) = package.document("styles.xml")? {
        styles.add(&own.root);
    }
    let mut views = Views::default();
    if let Some(settings) = package.document("settings.xml")? {
        views = Views::read(&settings.root);
    }
    let mut book = Book::new();
    if has_macros(&package) {
        book.note("The macros are left out. They are for LibreOffice and do not run in Excel.");
    }
    copy_properties(&mut package, &mut book)?;
    let mut reader = Reader {
        package: &mut package,
        book: &mut book,
        styles,
        looks: Looks::default(),
        formulas: Formulas::default(),
        views,
        media: Media::default(),
        names: Vec::new(),
        ranges: Vec::new(),
        validations: HashMap::new(),
        taken: HashSet::new(),
        strings: HashMap::new(),
        date1904: false,
        bars: 0,
        left: MAX_CELLS,
        steps: MAX_STEPS,
    };
    reader.read_names_of_sheets(&content)?;
    reader.read_ranges(&content);
    reader.read(&content)?;
    reader.finish();
    book.finish()
}

/// Names that Excel allows for these sheets, each only once.
fn sheet_names(old: &[String]) -> Vec<String> {
    let mut taken = HashSet::new();
    old.iter()
        .enumerate()
        .map(|(i, old)| {
            let mut name = old.clone();
            if check_sheet_name(&name).is_err() {
                let plain = name.replace(['[', ']', '*', '?', ':', '/', '\\'], "_");
                let short: String = plain.trim_matches('\'').chars().take(31).collect();
                name = short.trim().to_owned();
            }
            if check_sheet_name(&name).is_err() {
                name = format!("Sheet{}", i + 1);
            }
            let mut count = 1;
            let mut own = name.clone();
            while !taken.insert(own.to_lowercase()) {
                count += 1;
                let end = format!(" ({count})");
                let start: String = name.chars().take(31 - end.len()).collect();
                own = start + &end;
            }
            own
        })
        .collect()
}

/// Whether the file has code of its own, and not only the empty libraries that all files have.
fn has_macros(package: &Package<'_>) -> bool {
    package.part_names().iter().any(|name| {
        let file = name.rsplit('/').next().unwrap_or(name);
        let is_list = matches!(
            file,
            "script-lb.xml" | "script-lc.xml" | "dialog-lb.xml" | "dialog-lc.xml"
        );
        name.starts_with("Basic/") && file.ends_with(".xml") && !is_list
            || name.starts_with("Scripts/") && !file.is_empty()
    })
}

/// Takes the title and the author of the file along.
fn copy_properties(package: &mut Package<'_>, book: &mut Book) -> Result<(), String> {
    let Some(meta) = package.document("meta.xml")? else {
        return Ok(());
    };
    let Some(meta) = meta.root.child("meta") else {
        return Ok(());
    };
    let mut root = Element::new("cp:coreProperties")
        .with(
            "xmlns:cp",
            "http://schemas.openxmlformats.org/package/2006/metadata/core-properties",
        )
        .with("xmlns:dc", "http://purl.org/dc/elements/1.1/")
        .with("xmlns:dcterms", "http://purl.org/dc/terms/")
        .with("xmlns:xsi", "http://www.w3.org/2001/XMLSchema-instance");
    let author = meta
        .child("initial-creator")
        .or_else(|| meta.child("creator"));
    let words: Vec<String> = meta.all("keyword").take(100).map(Element::text).collect();
    for (name, text) in [
        ("dc:title", meta.child("title").map(Element::text)),
        ("dc:subject", meta.child("subject").map(Element::text)),
        ("dc:creator", author.map(Element::text)),
        ("cp:keywords", Some(words.join(", "))),
        (
            "dc:description",
            meta.child("description").map(Element::text),
        ),
    ] {
        if let Some(text) = text.filter(|t| !t.is_empty()) {
            root.push(Element::new(name).with_text(&text));
        }
    }
    if root.children.is_empty() {
        return Ok(());
    }
    let part = "docProps/core.xml";
    book.add_part(
        part,
        "application/vnd.openxmlformats-package.core-properties+xml",
        Document::new(root).to_xml(),
    );
    book.roots.add(
        "http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties",
        part,
    );
    Ok(())
}

/// Parts that are read as a whole.
const WHOLE: [&str; 14] = [
    "office:automatic-styles",
    "office:font-face-decls",
    "table:calculation-settings",
    "table:content-validations",
    "table:table-row",
    "table:named-expressions",
    "table:shapes",
    "table:table-protection",
    "loext:table-protection",
    "calcext:conditional-formats",
    "calcext:sparkline-groups",
    "office:forms",
    "table:scenario",
    "table:data-pilot-tables",
];
/// Parts that are not in the new workbook.
const SKIPPED: [&str; 6] = [
    "table:database-ranges",
    "table:dde-links",
    "table:tracked-changes",
    "table:label-ranges",
    "table:consolidation",
    "office:scripts",
];

impl Reader<'_, '_> {
    /// Finds the names of all sheets first, because formulas can name one that comes later.
    fn read_names_of_sheets(&mut self, content: &str) -> Result<(), String> {
        const TAG: &str = "<table:table ";
        let end = content.find("<table:dde-links").unwrap_or(content.len());
        let mut old = Vec::new();
        for (at, _) in content[..end].match_indices(TAG) {
            let event = quick_xml::Reader::from_str(&content[at..]).read_event();
            let (Ok(Event::Start(tag)) | Ok(Event::Empty(tag))) = event else {
                continue;
            };
            let name = Element::from_tag(&tag)?
                .attr("table:name")
                .unwrap_or_default();
            if outside_name(&name).is_some() {
                continue;
            }
            old.push(name);
            if old.len() > MAX_SHEETS {
                return Err(format!("The workbook has more than {MAX_SHEETS} sheets."));
            }
        }
        self.views.find_active(&old);
        self.names = sheet_names(&old);
        for (old, new) in old.iter().zip(&self.names) {
            if old != new {
                self.book.note(format!(
                    "The sheet \"{old}\" is now \"{new}\", because Excel does not allow its name."
                ));
                self.formulas
                    .renamed
                    .entry(old.clone())
                    .or_insert_with(|| new.clone());
            }
        }
        Ok(())
    }

    /// Counts work that no cell stands for.
    fn spend(&mut self, steps: usize) -> Result<(), String> {
        self.steps = self
            .steps
            .checked_sub(steps)
            .ok_or("The spreadsheet has too much in it to be opened.")?;
        Ok(())
    }

    fn read(&mut self, content: &str) -> Result<(), String> {
        let mut reader = quick_xml::Reader::from_str(content);
        let failed = |e: quick_xml::Error| format!("The spreadsheet cannot be read. {e}");
        let mut table: Option<Table> = None;
        let mut copy: Option<Copy> = None;
        let mut count = 0;
        loop {
            let start = reader.buffer_position() as usize;
            let (tag, is_empty) = match reader.read_event().map_err(failed)? {
                Event::Eof => break,
                Event::DocType(_) => {
                    return Err("The spreadsheet has a document type declaration.".into());
                }
                Event::End(e) => {
                    let name = e.name();
                    match (name.as_ref(), &mut table) {
                        ("table:table", _) => {
                            copy = None;
                            if let Some(table) = table.take() {
                                self.finish_table(table)?;
                            }
                        }
                        (_, Some(table)) => end_part(name.as_ref(), table),
                        _ => {}
                    }
                    continue;
                }
                Event::Start(e) => (e, false),
                Event::Empty(e) => (e, true),
                _ => continue,
            };
            let name = tag.name().as_ref().to_owned();
            let is_skipped = SKIPPED.contains(&name.as_str());
            let is_whole = WHOLE.contains(&name.as_str());
            if (is_skipped || is_whole) && !is_empty {
                reader.read_to_end(QName(&name)).map_err(failed)?;
            }
            if is_skipped {
                if name == "table:tracked-changes" && !is_empty {
                    self.book
                        .note("The record of who changed what is left out.");
                }
                continue;
            }
            if is_whole {
                let end = reader.buffer_position() as usize;
                crate::progress::add(end - start)?;
                let e = Document::parse(&content[start..end])?.root;
                if let Some(copy) = &mut copy {
                    if name == "table:table-row" {
                        self.read_copy(&e, copy)?;
                    }
                } else {
                    self.read_part(&e, table.as_mut())?;
                }
                continue;
            }
            let e = Element::from_tag(&tag)?;
            match (name.as_str(), &mut table) {
                ("table:table", None) if !is_empty && copy.is_none() => {
                    let old = e.attr("table:name").unwrap_or_default();
                    if let Some((address, sheet)) = outside_name(&old) {
                        copy = Some(self.start_copy(&address, sheet));
                        continue;
                    }
                    self.prepare_looks();
                    let name = self.names.get(count).cloned();
                    let name = name.unwrap_or_else(|| format!("Sheet{}", count + 1));
                    let mut new = Table::new(name, count, e);
                    new.wanted = self.header_rows(&new.name).collect();
                    count += 1;
                    table = Some(new);
                }
                ("table:table-source", Some(_)) => {
                    self.book.note("Sheets that came from other files stay as they are now, and are not brought up to date.");
                }
                ("table:table-column", Some(table)) => self.read_column(&e, table),
                ("table:table-column-group", Some(table)) if !is_empty => {
                    table.column_groups.start(&e)
                }
                ("table:table-row-group", Some(table)) if !is_empty => table.row_groups.start(&e),
                ("table:table-header-rows", Some(table)) => {
                    table
                        .header_rows
                        .get_or_insert((table.next_row, table.next_row));
                }
                ("table:table-header-columns", Some(table)) => {
                    table
                        .header_columns
                        .get_or_insert((table.next_col, table.next_col));
                }
                ("office:spreadsheet", None) if e.flag("table:structure-protected", false) => {
                    let guard = Element::new("workbookProtection").with("lockStructure", "1");
                    self.book.settings.push(guard);
                    if e.attr("table:protection-key")
                        .is_some_and(|k| !k.is_empty())
                    {
                        self.book.note(
                            "The order of the sheets stays protected, but without its password.",
                        );
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Adds the cell styles of the file once all of them are known.
    fn prepare_looks(&mut self) {
        if self.book.looks.cells.is_empty() {
            self.looks = Looks::new(&self.styles, self.book);
        }
    }

    fn read_part(&mut self, e: &Element, table: Option<&mut Table>) -> Result<(), String> {
        match (e.local(), table) {
            ("automatic-styles", None) => self.styles.add_list(e, false),
            ("font-face-decls", None) => self.styles.add_fonts(e),
            ("calculation-settings", None) => self.read_calculation(e),
            ("content-validations", None) => {
                for own in e.all("content-validation").take(MAX_VALIDATIONS) {
                    if let Some(name) = own.attr("table:name") {
                        self.validations.insert(name, own.clone());
                    }
                }
            }
            ("data-pilot-tables", None) if e.elements().next().is_some() => {
                self.book
                    .note("Pivot tables are now ordinary cells with the values they had.");
            }
            ("named-expressions", table) => {
                let place = table.map(|t| t.place);
                self.read_names(e, place);
            }
            ("table-row", Some(table)) => self.read_row(e, table)?,
            ("shapes", Some(table)) => {
                for shape in e.elements() {
                    self.keep_shape(shape, None, table);
                }
            }
            ("table-protection", Some(table)) => table.settings.protection = protection(e),
            ("conditional-formats", Some(table)) => {
                table.rules.extend(e.all("conditional-format").cloned());
            }
            ("sparkline-groups", Some(table)) => {
                table.cell_charts.extend(e.all("sparkline-group").cloned());
            }
            ("scenario", Some(table)) => {
                self.book.note(format!(
                    "The scenario \"{}\" is an ordinary sheet now.",
                    table.name
                ));
            }
            _ => {}
        }
        Ok(())
    }

    fn read_calculation(&mut self, e: &Element) {
        let start = e
            .child("null-date")
            .and_then(|d| d.attr("table:date-value"));
        if start.as_deref() == Some("1904-01-01") {
            self.date1904 = true;
            self.book.properties.set_attr("date1904", "1");
        }
        if e.flag("table:precision-as-shown", false) {
            self.book.precision = Some("0");
        }
        let Some(own) = e.child("iteration") else {
            return;
        };
        if own.attr("table:status").as_deref() == Some("enable") {
            let mut calculation = Element::new("calcPr").with("iterate", "1");
            if let Some(steps) = own.index("table:steps") {
                calculation.set_attr("iterateCount", &steps.clamp(1, 32_767).to_string());
            }
            if let Some(step) = own.number("table:maximum-difference") {
                calculation.set_attr("iterateDelta", &step.max(0.0).to_string());
            }
            self.book.calculation = Some(calculation);
        }
    }

    /// Writes what all sheets share.
    fn finish(&mut self) {
        let mut view = Element::new("workbookView");
        if self.views.active > 0 && self.views.active < self.names.len() {
            view.set_attr("activeTab", &self.views.active.to_string());
        }
        self.book
            .settings
            .push(Element::new("bookViews").with_child(view));
        for own in std::mem::take(&mut self.formulas.outside) {
            let mut links = Links::default();
            let link = own.into_link().element(&mut links);
            self.book.add_outside(link, &links);
        }
    }
}

/// Follows the end of a group, or of the rows and columns that are on every page.
fn end_part(name: &str, table: &mut Table) {
    match name {
        "table:table-column-group" => table.column_groups.end(),
        "table:table-row-group" => table.row_groups.end(),
        "table:table-header-rows" => {
            let last = table.next_row.saturating_sub(1);
            table.header_rows = table.header_rows.map(|(first, _)| (first.min(last), last));
        }
        "table:table-header-columns" => {
            let last = table.next_col.saturating_sub(1);
            table.header_columns = table
                .header_columns
                .map(|(first, _)| (first.min(last), last));
        }
        _ => {}
    }
}
