//! Puts the parts of the new workbook together.

use std::collections::{BTreeMap, HashSet};

use super::Converted;
use super::cells::Cells;
use super::filters::Table;
use super::looks::Looks;
use crate::sheets::package::{NewLink, Package, RELATIONSHIPS};
use crate::sheets::sheet_xml::{ORDER, text_element};
use crate::sheets::write::{new_theme, theme_xml};
use crate::sheets::xml::{Document, Element, Node};

pub const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const TYPES: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml";
const BOOK: &str = "xl/workbook.xml";
const DRAWING_TYPE: &str = "application/vnd.openxmlformats-officedocument.drawing+xml";
pub const CHART_TYPE: &str = "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";

/// The connections of a part to others.
#[derive(Default)]
pub struct Links(Vec<NewLink>);

impl Links {
    fn add_link(&mut self, kind: &str, target: &str, external: bool) -> String {
        let id = format!("rId{}", self.0.len() + 1);
        self.0.push(NewLink {
            id: id.clone(),
            kind: if kind.contains("://") {
                kind.to_owned()
            } else {
                format!("{RELATIONSHIPS}/{kind}")
            },
            target: target.to_owned(),
            external,
        });
        id
    }

    /// Connects to another part and returns the id of the connection.
    pub fn add(&mut self, kind: &str, part: &str) -> String {
        self.add_link(kind, part, false)
    }

    /// Connects to an address outside the file.
    pub fn add_outside(&mut self, kind: &str, address: &str) -> String {
        self.add_link(kind, address, true)
    }

    /// Keeps a connection with the id that a copied part knows it by.
    pub fn keep(&mut self, link: NewLink) {
        self.0.push(link);
    }
}

/// The texts that cells refer to by number.
#[derive(Default)]
pub struct Strings {
    text: String,
    count: usize,
}

impl Strings {
    pub fn add(&mut self, text: &str) {
        self.text.push_str("<si>");
        text_element("t".into(), text).write(&mut self.text);
        self.text.push_str("</si>");
        self.count += 1;
    }

    pub fn add_element(&mut self, item: &Element) {
        item.write(&mut self.text);
        self.count += 1;
    }

    pub fn count(&self) -> usize {
        self.count
    }
}

/// Text whose parts have their own looks, as an element with this name. Each part has the
/// properties of its font, and none when it looks like the cell.
pub fn rich_text(name: &str, parts: &[(String, Option<Element>)]) -> Element {
    let mut item = Element::new(name);
    for (text, look) in parts {
        let mut run = Element::new("r");
        if let Some(look) = look {
            run.push(look.clone());
        }
        run.push(text_element("t".into(), text));
        item.push(run);
    }
    item
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SheetKind {
    #[default]
    Cells,
    /// A sheet that is one large chart.
    Chart,
}

/// A sheet under construction.
pub struct Sheet {
    pub kind: SheetKind,
    /// Everything but the rows.
    pub root: Element,
    pub cells: Cells,
    pub links: Links,
}

impl Sheet {
    pub fn new(kind: SheetKind) -> Self {
        let name = match kind {
            SheetKind::Cells => "worksheet",
            SheetKind::Chart => "chartsheet",
        };
        Self {
            kind,
            root: Element::new(name)
                .with("xmlns", MAIN)
                .with("xmlns:r", RELATIONSHIPS),
            cells: Cells::default(),
            links: Links::default(),
        }
    }

    /// Adds a part of the sheet in its place among the others.
    pub fn add(&mut self, part: Element) {
        self.root.insert_ordered(part, ORDER);
    }

    /// Adds a part unless it says nothing.
    pub fn add_list(&mut self, mut list: Element, is_counted: bool) {
        let count = list.elements().count();
        if count == 0 {
            return;
        }
        if is_counted {
            list.set_attr("count", &count.to_string());
        }
        self.add(list);
    }
}

/// A number with its noun, such as `2 formulas`.
pub fn counted(count: usize, noun: &str) -> String {
    let end = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{end}")
}

/// Whether formulas can use the name.
fn is_table_name(name: &str) -> bool {
    let is_start = |c: char| c.is_alphabetic() || c == '_' || c == '\\';
    name.starts_with(is_start)
        && name.len() <= 255
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "_.\\".contains(c))
        && crate::sheets::model::Area::parse(name).is_none()
}

pub struct Book {
    pub package: Package<'static>,
    types: BTreeMap<String, String>,
    pub links: Links,
    pub looks: Looks,
    pub strings: Strings,
    pub properties: Element,
    /// Views, protection, and calculation, in any order.
    pub settings: Vec<Element>,
    sheets: Vec<Element>,
    pub names: Vec<Element>,
    outside: Vec<Element>,
    table_names: HashSet<String>,
    pub theme: Option<Vec<u8>>,
    macros: Option<Vec<u8>>,
    /// How many windows the workbook has.
    pub windows: usize,
    /// How the workbook is calculated.
    pub calculation: Option<Element>,
    /// Set when values are cut to the digits that cells show.
    pub precision: Option<&'static str>,
    /// Formulas that could not be read.
    pub unread: usize,
    /// Blocks of numbers for the boxes of notes.
    pub note_blocks: usize,
    notes: Vec<String>,
    counts: BTreeMap<&'static str, usize>,
}

impl Book {
    pub fn new() -> Self {
        Self {
            package: Package::empty(),
            types: BTreeMap::new(),
            links: Links::default(),
            looks: Looks::new(),
            strings: Strings::default(),
            properties: Element::new("workbookPr"),
            settings: Vec::new(),
            sheets: Vec::new(),
            names: Vec::new(),
            outside: Vec::new(),
            table_names: HashSet::new(),
            theme: None,
            macros: None,
            windows: 1,
            calculation: None,
            precision: None,
            unread: 0,
            note_blocks: 0,
            notes: Vec::new(),
            counts: BTreeMap::new(),
        }
    }

    /// Something that the new workbook leaves out, in plain words.
    pub fn note(&mut self, text: impl Into<String>) {
        let text = text.into();
        if !self.notes.contains(&text) {
            self.notes.push(text);
        }
    }

    /// Takes the macros along if there are any and the new file can have them.
    pub fn set_macros(&mut self, project: Result<Option<Vec<u8>>, String>, is_kept: bool) {
        match project {
            Ok(Some(_)) if !is_kept => self
                .note("The macros are left out. To keep them, save as a file that ends in .xlsm."),
            Ok(project) => self.macros = project,
            Err(error) => self.note(error),
        }
    }

    /// A new name such as `xl/charts/chart3.xml`.
    pub fn part_name(&mut self, stem: &'static str, extension: &str) -> String {
        let count = self.counts.entry(stem).or_default();
        *count += 1;
        format!("{stem}{count}.{extension}")
    }

    pub fn add_part(&mut self, name: &str, kind: &str, content: impl Into<Vec<u8>>) {
        self.package.set(name, content);
        self.types.insert(name.to_owned(), kind.to_owned());
    }

    pub fn connect(&mut self, part: &str, links: &Links) {
        if !links.0.is_empty() {
            self.package.set_relationships(part, &links.0);
        }
    }

    /// Adds the drawing of a sheet and connects the sheet to it.
    pub fn add_drawing(&mut self, sheet: &mut Sheet, drawing: Element, links: &Links) {
        let part = self.part_name("xl/drawings/drawing", "xml");
        self.add_part(&part, DRAWING_TYPE, Document::new(drawing).to_xml());
        self.connect(&part, links);
        let id = sheet.links.add("drawing", &part);
        sheet.add(Element::new("drawing").with("r:id", id));
    }

    /// Adds the tables of a sheet. Those that do not fit their cells stay ordinary cells.
    pub fn add_tables(&mut self, sheet: &mut Sheet, tables: Vec<Table>) {
        let mut list = Element::new("tableParts");
        let mut left_out = 0;
        for table in tables {
            if !table.is_whole() {
                left_out += 1;
                continue;
            }
            let number = self.table_names.len() + 1;
            let mut name = table.name.clone();
            if !is_table_name(&name) {
                name = format!("Table{number}");
            }
            while !self.table_names.insert(name.to_lowercase()) {
                name.push('_');
            }
            let part = self.part_name("xl/tables/table", "xml");
            let content = Document::new(table.element(number, &name)).to_xml();
            self.add_part(&part, &format!("{TYPES}.table+xml"), content);
            let id = sheet.links.add("table", &part);
            list.push(Element::new("tablePart").with("r:id", id));
        }
        if left_out > 0 {
            self.note(
                "Some tables are now ordinary cells, because their columns could not be read.",
            );
        }
        sheet.add_list(list, true);
    }

    /// Adds another workbook or program that formulas use. They know it by its number from one.
    pub fn add_outside(&mut self, link: Element, links: &Links) {
        let part = self.part_name("xl/externalLinks/externalLink", "xml");
        let root = Element::new("externalLink")
            .with("xmlns", MAIN)
            .with("xmlns:r", RELATIONSHIPS)
            .with_child(link);
        self.add_part(
            &part,
            &format!("{TYPES}.externalLink+xml"),
            Document::new(root).to_xml(),
        );
        self.connect(&part, links);
        let id = self.links.add("externalLink", &part);
        self.outside
            .push(Element::new("externalReference").with("r:id", id));
    }

    /// Adds a sheet after the others. `state` is `hidden` or `veryHidden` for a sheet out of sight.
    pub fn add_sheet(&mut self, name: &str, state: Option<&str>, mut sheet: Sheet) {
        let number = self.sheets.len() + 1;
        let (part, kind) = match sheet.kind {
            SheetKind::Cells => (
                self.part_name("xl/worksheets/sheet", "xml"),
                format!("{TYPES}.worksheet+xml"),
            ),
            SheetKind::Chart => (
                self.part_name("xl/chartsheets/sheet", "xml"),
                format!("{TYPES}.chartsheet+xml"),
            ),
        };
        if sheet.kind == SheetKind::Cells {
            if let Some(area) = sheet.cells.area() {
                sheet.add(Element::new("dimension").with("ref", area));
            }
            sheet.add(Element::new("sheetData").with_text(" "));
            let doc = Document::new(sheet.root).to_xml();
            let mark = "<sheetData> </sheetData>";
            let (before, after) = doc.split_once(mark).unwrap_or((&doc, ""));
            let packed = sheet.cells.into_part(
                &format!("{before}<sheetData>"),
                &format!("</sheetData>{after}"),
            );
            self.package.set_packed(&part, packed);
        } else {
            self.package.set(&part, Document::new(sheet.root).to_xml());
        }
        self.types.insert(part.clone(), kind);
        self.connect(&part, &sheet.links);
        let link = match sheet.kind {
            SheetKind::Cells => "worksheet",
            SheetKind::Chart => "chartsheet",
        };
        let id = self.links.add(link, &part);
        let mut entry = Element::new("sheet")
            .with("name", name)
            .with("sheetId", number);
        if let Some(state) = state {
            entry.set_attr("state", state);
        }
        self.sheets.push(entry.with("r:id", id));
    }

    /// Writes the workbook.
    pub fn finish(mut self) -> Result<Converted, String> {
        if self.sheets.is_empty() {
            return Err("The workbook has no sheets.".into());
        }
        let styles = std::mem::take(&mut self.looks).into_document().to_xml();
        self.add_part("xl/styles.xml", &format!("{TYPES}.styles+xml"), styles);
        self.links.add("styles", "xl/styles.xml");
        let theme = self
            .theme
            .take()
            .unwrap_or_else(|| theme_xml(&new_theme()).into_bytes());
        let part = "xl/theme/theme1.xml";
        self.add_part(
            part,
            "application/vnd.openxmlformats-officedocument.theme+xml",
            theme,
        );
        self.links.add("theme", part);
        if self.strings.count > 0 {
            let strings = std::mem::take(&mut self.strings);
            let part = "xl/sharedStrings.xml";
            let text = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<sst xmlns=\"{MAIN}\" uniqueCount=\"{}\">{}</sst>",
                strings.count, strings.text
            );
            self.add_part(part, &format!("{TYPES}.sharedStrings+xml"), text);
            self.links.add("sharedStrings", part);
        }
        let has_macros = self.macros.is_some();
        if let Some(macros) = self.macros.take() {
            let part = "xl/vbaProject.bin";
            self.add_part(part, "application/vnd.ms-office.vbaProject", macros);
            self.links.add(
                "http://schemas.microsoft.com/office/2006/relationships/vbaProject",
                part,
            );
        }
        if self.unread > 0 {
            let count = counted(self.unread, "formula");
            self.note(format!(
                "{count} could not be read. The last value stays instead."
            ));
        }
        let mut calculation = self.calculation.take().unwrap_or_default();
        calculation.name = "calcPr".into();
        if let Some(value) = self.precision {
            calculation.set_attr("fullPrecision", value);
        }
        if calculation.attrs().next().is_some() {
            self.settings.push(calculation);
        }
        self.write_workbook(has_macros);
        self.write_types();
        let mut root = Links::default();
        root.add("officeDocument", BOOK);
        self.package.set_relationships("", &root.0);
        Ok(Converted {
            bytes: self.package.save()?,
            notes: self.notes,
            has_macros,
        })
    }

    fn write_workbook(&mut self, has_macros: bool) {
        const PLACES: &[&str] = &[
            "fileSharing",
            "workbookPr",
            "workbookProtection",
            "bookViews",
            "sheets",
            "externalReferences",
            "definedNames",
            "calcPr",
        ];
        let list = |name: &str, items: Vec<Element>| {
            let mut list = Element::new(name);
            list.children = items.into_iter().map(Node::Element).collect();
            list
        };
        let mut root = Element::new("workbook")
            .with("xmlns", MAIN)
            .with("xmlns:r", RELATIONSHIPS);
        let mut parts = std::mem::take(&mut self.settings);
        parts.push(self.properties.clone());
        parts.push(list("sheets", std::mem::take(&mut self.sheets)));
        for (name, items) in [
            ("externalReferences", std::mem::take(&mut self.outside)),
            ("definedNames", std::mem::take(&mut self.names)),
        ] {
            if !items.is_empty() {
                parts.push(list(name, items));
            }
        }
        for part in parts {
            root.insert_ordered(part, PLACES);
        }
        let kind = if has_macros {
            "application/vnd.ms-excel.sheet.macroEnabled.main+xml".to_owned()
        } else {
            format!("{TYPES}.sheet.main+xml")
        };
        self.add_part(BOOK, &kind, Document::new(root).to_xml());
        let links = std::mem::take(&mut self.links);
        self.connect(BOOK, &links);
    }

    fn write_types(&mut self) {
        const DEFAULTS: [(&str, &str); 12] = [
            (
                "rels",
                "application/vnd.openxmlformats-package.relationships+xml",
            ),
            ("xml", "application/xml"),
            ("bmp", "image/bmp"),
            ("emf", "image/x-emf"),
            ("gif", "image/gif"),
            ("jpeg", "image/jpeg"),
            ("jpg", "image/jpeg"),
            ("pict", "image/pict"),
            ("png", "image/png"),
            ("svg", "image/svg+xml"),
            ("tiff", "image/tiff"),
            ("wmf", "image/x-wmf"),
        ];
        let mut root = Element::new("Types").with(
            "xmlns",
            "http://schemas.openxmlformats.org/package/2006/content-types",
        );
        for (extension, kind) in DEFAULTS {
            root.push(
                Element::new("Default")
                    .with("Extension", extension)
                    .with("ContentType", kind),
            );
        }
        for (part, kind) in &self.types {
            root.push(
                Element::new("Override")
                    .with("PartName", format!("/{part}"))
                    .with("ContentType", kind),
            );
        }
        self.package
            .set("[Content_Types].xml", Document::new(root).to_xml());
    }
}
