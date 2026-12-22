//! Reads an .xlsx into the workbook model, and keeps its parts at hand for editing.

use std::collections::HashMap;
use std::sync::Arc;

use memchr::memmem;

use super::drawings::read_drawings;
use super::edit::Known;
use super::filter::read_columns;
use super::formula::rewrite::from_file;
use super::model::{
    Area, ColumnSpan, CondKind, CondRule, CondValue, DefinedName, FileKind, MAX_COLS, MAX_ROWS,
    PageSetup, Sheet, StyleChange, Table, Validation, View, Visibility, Workbook,
};
use super::notes::{read_boxes, read_comments, read_people, read_talks};
use super::package::{Package, Relationship};
use super::properties::read_properties;
use super::protection::{read_edit_ranges, read_lock, read_protection};
use super::read_cells::{Context, Scan, SharedText, read_text_item, unescape_text};
use super::sheet_xml::SheetXml;
use super::styles::{Palette, StyleSheet, read_theme};
use super::xml::{Document, Element};

/// Cells read from one workbook. They take about 60 bytes each.
pub const MAX_CELLS: usize = 20_000_000;
const MAX_SHEETS: usize = 1_000;
const MAX_STRINGS: usize = 4_000_000;
const MAX_LIST: usize = 100_000;

pub struct SheetFile {
    pub name: String,
    pub visibility: Visibility,
    pub part: String,
    /// Missing for sheets that hold only a chart or a macro.
    pub xml: Option<SheetXml>,
}

/// An open .xlsx: its package and the parts that nearly every change touches.
pub struct XlsxFile<'a> {
    pub package: Package<'a>,
    pub workbook_part: String,
    pub workbook: Document,
    pub styles_part: String,
    pub styles: StyleSheet,
    pub strings_part: Option<String>,
    pub strings: Arc<Vec<SharedText>>,
    pub sheets: Vec<SheetFile>,
    pub truncated: bool,
}

fn read_strings(text: &str, styles: &StyleSheet) -> Result<Vec<SharedText>, String> {
    let items = match read_plain_strings(text, styles) {
        Some(items) => items,
        None => read_any_strings(text, styles)?,
    };
    if items.len() > MAX_STRINGS {
        return Err("The workbook has too many texts.".into());
    }
    Ok(items)
}

/// Reads the list when it has only the usual tags. Lists can have millions of texts.
fn read_plain_strings(text: &str, styles: &StyleSheet) -> Option<Vec<SharedText>> {
    let start = memmem::find(text.as_bytes(), b"sst")?;
    let prefix = text[..start].rsplit('<').next()?;
    if memmem::find(&text.as_bytes()[start..], b"<!").is_some() {
        return None;
    }
    let (list, item, plain) = (
        format!("{prefix}sst"),
        format!("{prefix}si"),
        format!("{prefix}t"),
    );
    let mut scan = Scan::new(text);
    scan.at = start - prefix.len() - 1;
    let mut items = Vec::new();
    if !scan.open(&list) || scan.attributes(|_, _| {})? {
        return None;
    }
    while items.len() <= MAX_STRINGS {
        scan.skip_space();
        if scan.close(&list).is_some() {
            return Some(items);
        }
        let start = scan.at;
        if !scan.open(&item) {
            return None;
        }
        if scan.attributes(|_, _| {})? {
            items.push(SharedText::default());
            continue;
        }
        let inside = scan.at;
        let mut read = || {
            let is_text = scan.open(&plain) && !scan.attributes(|_, _| {})?;
            let text = is_text.then(|| scan.text_of(&plain)).flatten()?;
            scan.close(&item).map(|()| text)
        };
        if let Some(text) = read() {
            items.push(SharedText {
                text: match text.contains("_x") {
                    true => unescape_text(text.into_owned()).into(),
                    false => text.into(),
                },
                runs: Vec::new(),
            });
            continue;
        }
        let close = format!("</{item}>");
        let end = memmem::find(&text.as_bytes()[inside..], close.as_bytes())?;
        scan.at = inside + end + close.len();
        let item = Document::parse(&text[start..scan.at]).ok()?;
        items.push(read_text_item(&item.root, styles));
    }
    Some(items)
}

fn read_any_strings(text: &str, styles: &StyleSheet) -> Result<Vec<SharedText>, String> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(text);
    let mut items = Vec::new();
    let bad = |e: quick_xml::Error| format!("The workbook's texts cannot be read. {e}");
    loop {
        let start = reader.buffer_position() as usize;
        match reader.read_event().map_err(bad)? {
            Event::Eof => break,
            Event::Start(e) if super::xml::local(e.name().as_ref()) == "si" => {
                let name = e.name().as_ref().to_owned();
                reader
                    .read_to_end(quick_xml::name::QName(&name))
                    .map_err(bad)?;
                let end = reader.buffer_position() as usize;
                let item = Document::parse(&text[start..end])?;
                items.push(read_text_item(&item.root, styles));
            }
            Event::Empty(e) if super::xml::local(e.name().as_ref()) == "si" => {
                items.push(SharedText::default());
            }
            Event::DocType(_) => return Err("The workbook's texts cannot be read.".into()),
            _ => {}
        }
        if items.len() > MAX_STRINGS {
            break;
        }
    }
    Ok(items)
}

fn find_kind<'r>(links: &'r [Relationship], kind: &str) -> Option<&'r Relationship> {
    links.iter().find(|r| r.kind == kind && !r.external)
}

/// The large parts of a workbook as they are in a file, so that the next change does not have to
/// read them again.
#[derive(Debug, Clone, Default)]
pub struct KnownParts {
    sheets: HashMap<String, SheetXml>,
    strings: Option<(String, Arc<Vec<SharedText>>)>,
}

/// The part with the workbook, or where it is usually when the file does not say.
pub fn workbook_part(package: &mut Package<'_>) -> Result<String, String> {
    let links = package.relationships("")?;
    let named = find_kind(&links, "officeDocument").map(|r| r.target.clone());
    let named = named.filter(|part| package.contains(part));
    Ok(named.unwrap_or_else(|| "xl/workbook.xml".into()))
}

impl<'a> XlsxFile<'a> {
    pub fn open(bytes: &'a [u8]) -> Result<Self, String> {
        Self::open_with(bytes, &KnownParts::default())
    }

    /// Opens a file of which some parts are known already.
    pub fn open_with(bytes: &'a [u8], known: &KnownParts) -> Result<Self, String> {
        let mut package = Package::open(bytes)?;
        package.expect_cells();
        let workbook_part = workbook_part(&mut package)?;
        let workbook = package
            .document(&workbook_part)?
            .ok_or("The file has no workbook in it.")?;
        if workbook.root.local() != "workbook" {
            return Err("The file is not an Excel workbook.".into());
        }
        let links = package.relationships(&workbook_part)?;
        let theme = match find_kind(&links, "theme") {
            Some(link) => match package.document(&link.target)? {
                Some(doc) => read_theme(&doc),
                None => Default::default(),
            },
            None => Default::default(),
        };
        let styles_link = find_kind(&links, "styles").map(|r| r.target.clone());
        let styles_part = styles_link.unwrap_or_else(|| "xl/styles.xml".into());
        let styles = match package.document(&styles_part)? {
            Some(doc) => StyleSheet::new(doc, theme),
            None => StyleSheet {
                changed: false,
                ..StyleSheet::blank(theme)
            },
        };
        let strings_part = find_kind(&links, "sharedStrings").map(|r| r.target.clone());
        let strings_part = strings_part.or_else(|| {
            let usual = "xl/sharedStrings.xml";
            package.contains(usual).then(|| usual.to_owned())
        });
        let strings = match (&strings_part, &known.strings) {
            (Some(part), Some((name, strings))) if part == name => strings.clone(),
            (Some(part), _) => match package.text(part)? {
                Some(text) => {
                    let strings = read_strings(&text, &styles)?;
                    crate::progress::add(text.len())?;
                    Arc::new(strings)
                }
                None => Arc::default(),
            },
            (None, _) => Arc::default(),
        };
        let mut file = Self {
            package,
            workbook_part,
            workbook,
            styles_part,
            styles,
            strings_part,
            strings,
            sheets: Vec::new(),
            truncated: false,
        };
        file.open_sheets(&links, known)?;
        Ok(file)
    }

    /// Reads the workbook and keeps what the first change needs. Only the rows take memory, which
    /// the workbook has too, and their text is read from the file again.
    pub fn into_shown(mut self) -> Result<Known, String> {
        let book = Arc::new(self.read()?);
        let mut sheets = HashMap::new();
        for sheet in self.sheets {
            if let Some(mut xml) = sheet.xml
                && xml.forget_text()
            {
                sheets.insert(sheet.part, xml);
            }
        }
        let strings = self.strings_part.map(|part| (part, self.strings));
        Ok(Known {
            book,
            parts: KnownParts { sheets, strings },
        })
    }

    /// The large parts, once they are the same as in a saved file.
    pub fn into_known(mut self) -> Result<Known, String> {
        let book = Arc::new(self.read()?);
        let mut sheets = HashMap::new();
        for index in 0..self.sheets.len() {
            if let Some(mut xml) = self.sheets[index].xml.take() {
                xml.compress(self.context())?;
                sheets.insert(self.sheets[index].part.clone(), xml);
            }
        }
        let strings = self.strings_part.map(|part| (part, self.strings));
        Ok(Known {
            book,
            parts: KnownParts { sheets, strings },
        })
    }

    pub fn context(&self) -> Context<'_> {
        Context {
            strings: &self.strings,
            styles: &self.styles,
            date1904: self.date1904(),
        }
    }

    fn open_sheets(&mut self, links: &[Relationship], known: &KnownParts) -> Result<(), String> {
        let Some(list) = self.workbook.root.child("sheets") else {
            return Err("The workbook has no sheets.".into());
        };
        let entries: Vec<(String, Option<String>, Visibility)> = list
            .all("sheet")
            .take(MAX_SHEETS)
            .map(|e| {
                let visibility = match e.attr("state").as_deref() {
                    Some("hidden") => Visibility::Hidden,
                    Some("veryHidden") => Visibility::VeryHidden,
                    _ => Visibility::Visible,
                };
                (
                    e.attr("name").unwrap_or_default(),
                    e.rel_id("id"),
                    visibility,
                )
            })
            .collect();
        let mut left = MAX_CELLS;
        for (index, (name, id, visibility)) in entries.into_iter().enumerate() {
            let link = links
                .iter()
                .find(|r| Some(&r.id) == id.as_ref() && !r.external);
            let part = match link {
                Some(link) => link.target.clone(),
                None => format!("xl/worksheets/sheet{}.xml", index + 1),
            };
            let is_grid = link.is_none_or(|l| l.kind == "worksheet");
            let mut stored = known.sheets.get(&part).filter(|_| is_grid).cloned();
            let needs_text = stored.as_ref().is_none_or(SheetXml::needs_text);
            let text = match is_grid && needs_text {
                true => self.package.text(&part)?,
                false => None,
            };
            let failed = |e: String| format!("Sheet \"{name}\": {e}");
            if let (Some(xml), Some(text)) = (&mut stored, &text) {
                xml.load_text(text).map_err(failed)?;
            }
            let xml = match text.filter(|_| stored.is_none()) {
                Some(text) => {
                    let (xml, truncated) = SheetXml::parse(text, left).map_err(failed)?;
                    self.truncated |= truncated;
                    Some(xml)
                }
                None => stored,
            };
            if let Some(xml) = &xml {
                xml.read(self.context()).map_err(failed)?;
                left -= xml.cell_count().min(left);
            }
            self.sheets.push(SheetFile {
                name,
                visibility,
                part,
                xml,
            });
        }
        if self.sheets.is_empty() {
            return Err("The workbook has no sheets.".into());
        }
        Ok(())
    }

    /// Whether dates count from 1904 instead of 1900.
    pub fn date1904(&self) -> bool {
        let properties = self.workbook.root.child("workbookPr");
        properties.is_some_and(|e| e.flag("date1904", false))
    }

    /// Reads the parts as they are now into the model.
    pub fn read(&mut self) -> Result<Workbook, String> {
        let mut book = Workbook::new(FileKind::Xlsx);
        let root = &self.workbook.root;
        book.date1904 = self.date1904();
        book.code_name = root.child("workbookPr").and_then(|e| e.attr("codeName"));
        book.active = root
            .path(&["bookViews", "workbookView"])
            .and_then(|e| e.index("activeTab"))
            .unwrap_or(0)
            .min(self.sheets.len() - 1);
        if let Some(names) = root.child("definedNames") {
            book.names = names
                .all("definedName")
                .take(MAX_LIST)
                .filter_map(|e| {
                    Some(DefinedName {
                        name: e.attr("name")?,
                        sheet: e.index("localSheetId"),
                        formula: from_file(e.text().trim()),
                        hidden: e.flag("hidden", false),
                        comment: e.attr("comment").unwrap_or_default(),
                    })
                })
                .collect();
        }
        book.lock = read_lock(root);
        book.properties = read_properties(&mut self.package)?;
        book.theme = self.styles.palette.theme.clone();
        book.styles = self.styles.cell_styles();
        book.named_styles = self.styles.named_styles();
        let changes = self.styles.changes();
        for index in 0..self.sheets.len() {
            let mut sheet = Sheet {
                name: self.sheets[index].name.clone(),
                visibility: self.sheets[index].visibility,
                part: self.sheets[index].part.clone(),
                ..Sheet::default()
            };
            match self.sheets[index].xml.take() {
                Some(xml) => {
                    let read = xml.read(self.context());
                    let result = read.and_then(|()| {
                        self.read_sheet(&xml, &mut sheet, &changes, &mut book.notes)
                    });
                    self.sheets[index].xml = Some(xml);
                    result?;
                }
                None => {
                    let part = sheet.part.clone();
                    self.read_parts(&part, &mut sheet)?;
                    if sheet.drawings.is_empty() {
                        book.notes
                            .push(format!("Sheet \"{}\" is not a grid of cells.", sheet.name));
                    }
                }
            }
            book.sheets.push(sheet);
        }
        let (package, styles) = (&mut self.package, &self.styles);
        let root = &self.workbook.root;
        super::pivot::read::read_all(package, root, &self.workbook_part, styles, &mut book)?;
        super::slicers::read::read_all(package, root, &self.workbook_part, &mut book)?;
        if self.truncated {
            book.notes
                .push(format!("Only the first {MAX_CELLS} cells were read."));
        }
        Ok(book)
    }

    /// A sheet without its cells: the sizes of its columns, and those of some rows.
    pub fn frame(
        &self,
        index: usize,
        rows: std::ops::RangeInclusive<u32>,
    ) -> Result<(Workbook, Sheet), String> {
        let mut book = Workbook::new(FileKind::Xlsx);
        book.styles = self.styles.cell_styles();
        let mut sheet = Sheet::default();
        if let Some(xml) = &self.sheets[index].xml {
            read_settings(&xml.doc.root, &self.styles.palette, &mut sheet);
            for row in rows {
                let element = xml.row_element(row);
                if let Some(height) = element.and_then(|e| points(&e, "ht")) {
                    sheet.rows.row_mut(row).height = Some(height);
                }
            }
        }
        Ok((book, sheet))
    }

    fn read_sheet(
        &mut self,
        xml: &SheetXml,
        sheet: &mut Sheet,
        changes: &[StyleChange],
        notes: &mut Vec<String>,
    ) -> Result<(), String> {
        read_settings(&xml.doc.root, &self.styles.palette, sheet);
        read_rules(&xml.doc.root, &self.styles.palette, changes, sheet);
        if let Some(filter) = xml.doc.root.child("autoFilter") {
            sheet.filter_rules = read_columns(filter, &self.styles);
        }
        let part = sheet.part.clone();
        self.read_parts(&part, sheet)?;
        let is_cut;
        (sheet.rows, is_cut) = xml.rows(&sheet.tables);
        if is_cut {
            notes.push(format!(
                "Sheet \"{}\" has too many formulas. Some show only their value.",
                sheet.name
            ));
        }
        if let Some(links) = xml.doc.root.child("hyperlinks") {
            let targets = self.package.relationships(&part)?;
            for link in links.all("hyperlink").take(MAX_LIST) {
                let Some(area) = link.attr("ref").and_then(|r| Area::parse(&r)) else {
                    continue;
                };
                let id = link.rel_id("id");
                let outside = targets.iter().find(|t| Some(&t.id) == id.as_ref());
                let place = link.attr("location").map(|l| format!("#{l}"));
                let address = match (outside, place) {
                    (Some(link), place) => link.target.clone() + place.as_deref().unwrap_or(""),
                    (None, Some(place)) => place,
                    (None, None) => continue,
                };
                sheet.links.push((area, address));
                let tip = link.attr("tooltip").filter(|t| !t.is_empty());
                sheet.link_tips.extend(tip.map(|tip| (area, tip)));
            }
        }
        Ok(())
    }

    /// Tables, drawings, and comments, which have parts of their own.
    fn read_parts(&mut self, part: &str, sheet: &mut Sheet) -> Result<(), String> {
        // They add to the notes, so they are read after them.
        let (mut boxes, mut talks) = (Vec::new(), Vec::new());
        for link in self.package.relationships(part)? {
            if link.external {
                continue;
            }
            match link.kind.as_str() {
                "vmlDrawing" => boxes.push(link.target),
                "threadedComment" => talks.push(link.target),
                "table" => {
                    if let Some(doc) = self.package.document(&link.target)?
                        && let Some(table) = read_table(&doc.root, &link.target, &self.styles)
                    {
                        sheet.tables.push(table);
                    }
                }
                "drawing" => {
                    read_drawings(&mut self.package, &link.target, &self.styles.palette, sheet)?;
                }
                "comments" => {
                    if let Some(doc) = self.package.document(&link.target)? {
                        read_comments(&doc.root, sheet);
                    }
                }
                _ => {}
            }
        }
        if sheet.comments.is_empty() {
            return Ok(());
        }
        for part in boxes {
            // Older programs write boxes that are not quite XML. They only say where notes are.
            if let Ok(Some(doc)) = self.package.document(&part) {
                read_boxes(&doc.root, sheet);
            }
        }
        if !talks.is_empty() {
            let people = read_people(&mut self.package, &self.workbook_part)?;
            for part in talks {
                if let Some(doc) = self.package.document(&part)? {
                    read_talks(&doc.root, &people, sheet);
                }
            }
        }
        Ok(())
    }
}

pub fn areas(text: &str) -> Vec<Area> {
    text.split_whitespace()
        .take(MAX_LIST)
        .filter_map(Area::parse)
        .collect()
}

fn points(e: &Element, name: &str) -> Option<f32> {
    e.number(name).map(|v| v.clamp(0.0, 409.5) as f32)
}

fn read_view(view: &Element) -> View {
    let zoom = view.index("zoomScale").map(|z| z.clamp(10, 400) as u32);
    // With panes, the part that scrolls has its own corner.
    let scrolled = view.child("pane").unwrap_or(view);
    let corner = scrolled.attr("topLeftCell").and_then(|c| Area::parse(&c));
    View {
        zoom: zoom.filter(|z| *z != 100),
        hide_headings: !view.flag("showRowColHeaders", true),
        hide_zeros: !view.flag("showZeros", true),
        show_formulas: view.flag("showFormulas", false),
        mode: view.attr("view").filter(|v| v != "normal"),
        corner: corner.map_or((0, 0), |c| (c.top, c.left)),
    }
}

fn read_settings(root: &Element, palette: &Palette, sheet: &mut Sheet) {
    if let Some(view) = root.path(&["sheetViews", "sheetView"]) {
        sheet.hide_gridlines = !view.flag("showGridLines", true);
        sheet.right_to_left = view.flag("rightToLeft", false);
        sheet.view = read_view(view);
        if let Some(pane) = view.child("pane")
            && matches!(
                pane.attr("state").as_deref(),
                Some("frozen" | "frozenSplit")
            )
        {
            let count = |name: &str, limit: u32| {
                pane.number(name)
                    .map_or(0, |v| v.clamp(0.0, f64::from(limit)) as u32)
            };
            sheet.freeze = (count("ySplit", MAX_ROWS - 1), count("xSplit", MAX_COLS - 1));
        }
    }
    if let Some(format) = root.child("sheetFormatPr") {
        sheet.default_row_height = points(format, "defaultRowHeight");
        // The base width counts only the digits, and Excel adds five pixels around them.
        let base = format.number("baseColWidth").map(|w| w + 5.0 / 7.0);
        sheet.default_col_width = format
            .number("defaultColWidth")
            .or(base)
            .map(|w| w.clamp(0.0, 255.0));
    }
    if let Some(cols) = root.child("cols") {
        for col in cols.all("col").take(MAX_COLS as usize) {
            let (Some(first), Some(last)) = (col.index("min"), col.index("max")) else {
                continue;
            };
            let first = first.clamp(1, MAX_COLS as usize) as u32 - 1;
            let last = last.clamp(1, MAX_COLS as usize) as u32 - 1;
            if last < first {
                continue;
            }
            sheet.columns.push(ColumnSpan {
                first,
                last,
                width: col.number("width").map(|w| w.clamp(0.0, 255.0)),
                hidden: col.flag("hidden", false),
                level: col.index("outlineLevel").unwrap_or(0).min(7) as u8,
                collapsed: col.flag("collapsed", false),
                style: col.index("style").map(|s| s as u32),
            });
        }
        sheet.columns.sort_by_key(|c| c.first);
        let mut end = None;
        sheet.columns.retain(|c| {
            let keep = end.is_none_or(|e| c.first > e);
            if keep {
                end = Some(c.last);
            }
            keep
        });
    }
    if let Some(merges) = root.child("mergeCells") {
        let read = |e: &Element| Area::parse(&e.attr("ref")?).filter(|a| a.cells() > 1);
        sheet.merges = merges
            .all("mergeCell")
            .take(MAX_LIST)
            .filter_map(read)
            .collect();
    }
    let properties = root.child("sheetPr");
    if let Some(outline) = properties.and_then(|p| p.child("outlinePr")) {
        sheet.summary_above = !outline.flag("summaryBelow", true);
        sheet.summary_left = !outline.flag("summaryRight", true);
    }
    sheet.code_name = properties.and_then(|e| e.attr("codeName"));
    sheet.tab_color = properties
        .and_then(|e| e.child("tabColor"))
        .and_then(|c| palette.color(c));
    sheet.auto_filter = root
        .child("autoFilter")
        .and_then(|e| Area::parse(&e.attr("ref")?));
    let fits = properties
        .and_then(|e| e.child("pageSetUpPr"))
        .is_some_and(|e| e.flag("fitToPage", false));
    read_page(root, fits, &mut sheet.page);
    sheet.protection = read_protection(root);
    sheet.edit_ranges = read_edit_ranges(root);
}

fn read_page(root: &Element, fits: bool, page: &mut PageSetup) {
    let setup = root.child("pageSetup");
    if let Some(setup) = setup {
        page.landscape = setup.attr("orientation").as_deref() == Some("landscape");
        page.paper = setup.index("paperSize").map_or(1, |p| p.min(1000) as u32);
        page.scale = setup
            .index("scale")
            .map_or(100, |s| s.clamp(10, 400) as u32);
        page.over_then_down = setup.attr("pageOrder").as_deref() == Some("overThenDown");
        page.black_and_white = setup.flag("blackAndWhite", false);
        page.draft = setup.flag("draft", false);
        page.first_page = (setup.index("firstPageNumber"))
            .filter(|_| setup.flag("useFirstPageNumber", false))
            .map(|n| n.min(32_767) as u32);
    }
    if fits {
        let pages = |name: &str| {
            setup
                .and_then(|s| s.index(name))
                .map_or(1, |n| n.min(32_767) as u32)
        };
        page.fit = Some((pages("fitToWidth"), pages("fitToHeight")));
    }
    if let Some(margins) = root.child("pageMargins") {
        for (i, name) in ["left", "right", "top", "bottom"].into_iter().enumerate() {
            if let Some(margin) = margins.number(name) {
                page.margins[i] = margin.clamp(0.0, 20.0) as f32;
            }
        }
        for (i, name) in ["header", "footer"].into_iter().enumerate() {
            if let Some(margin) = margins.number(name) {
                page.edges[i] = margin.clamp(0.0, 20.0) as f32;
            }
        }
    }
    if let Some(options) = root.child("printOptions") {
        page.gridlines = options.flag("gridLines", false);
        page.headings = options.flag("headings", false);
        page.center_horizontally = options.flag("horizontalCentered", false);
        page.center_vertically = options.flag("verticalCentered", false);
    }
    let breaks = |name: &str| -> Vec<u32> {
        let list = root.child(name);
        let ids = list.into_iter().flat_map(|b| b.all("brk")).take(MAX_LIST);
        let mut ids: Vec<u32> = ids
            .filter_map(|b| b.index("id"))
            .map(|i| i as u32)
            .collect();
        ids.sort_unstable();
        ids
    };
    page.row_breaks = breaks("rowBreaks");
    page.col_breaks = breaks("colBreaks");
    if let Some(text) = root.child("headerFooter") {
        let get = |name: &str| text.child(name).map(Element::text).unwrap_or_default();
        page.header = get("oddHeader");
        page.footer = get("oddFooter");
    }
}

fn read_value_object(e: &Element) -> CondValue {
    let value = e.attr("val").unwrap_or_default();
    let number = value.trim().parse::<f64>().ok().filter(|v| v.is_finite());
    match (e.attr("type").as_deref(), number) {
        (Some("min" | "autoMin"), _) => CondValue::Min,
        (Some("max" | "autoMax"), _) => CondValue::Max,
        (Some("percent"), Some(v)) => CondValue::Percent(v),
        (Some("percentile"), Some(v)) => CondValue::Percentile(v),
        (Some("num"), Some(v)) => CondValue::Number(v),
        _ => CondValue::Formula(from_file(&value)),
    }
}

fn read_condition(rule: &Element, palette: &Palette) -> CondKind {
    let formulas: Vec<String> = rule.all("formula").map(|f| from_file(&f.text())).collect();
    let text = || rule.attr("text").unwrap_or_default();
    let kind = rule.attr("type").unwrap_or_default();
    match kind.as_str() {
        "cellIs" => CondKind::CellIs(rule.attr("operator").unwrap_or_default(), formulas),
        "expression" => CondKind::Expression(formulas.into_iter().next().unwrap_or_default()),
        "colorScale" => {
            let scale = rule.child("colorScale");
            let values = scale
                .into_iter()
                .flat_map(|s| s.all("cfvo"))
                .map(read_value_object);
            let colors = scale.into_iter().flat_map(|s| s.all("color"));
            let colors = colors.map(|c| palette.color(c).unwrap_or_default());
            CondKind::ColorScale(values.zip(colors).take(3).collect())
        }
        "dataBar" => {
            let bar = rule.child("dataBar");
            let mut values = bar
                .into_iter()
                .flat_map(|b| b.all("cfvo"))
                .map(read_value_object);
            CondKind::DataBar {
                low: values.next().unwrap_or(CondValue::Min),
                high: values.next().unwrap_or(CondValue::Max),
                color: bar
                    .and_then(|b| b.child("color"))
                    .and_then(|c| palette.color(c))
                    .unwrap_or([0x63, 0x8E, 0xC6]),
                show_value: bar.is_none_or(|b| b.flag("showValue", true)),
            }
        }
        "iconSet" => {
            let icons = rule.child("iconSet");
            CondKind::IconSet {
                name: icons
                    .and_then(|i| i.attr("iconSet"))
                    .unwrap_or_else(|| "3TrafficLights1".into()),
                thresholds: icons
                    .into_iter()
                    .flat_map(|i| i.all("cfvo"))
                    .take(5)
                    .map(read_value_object)
                    .collect(),
                reverse: icons.is_some_and(|i| i.flag("reverse", false)),
                show_value: icons.is_none_or(|i| i.flag("showValue", true)),
            }
        }
        "top10" => CondKind::Top {
            rank: rule.index("rank").unwrap_or(10).min(1000) as u32,
            percent: rule.flag("percent", false),
            bottom: rule.flag("bottom", false),
        },
        "aboveAverage" => CondKind::AboveAverage {
            above: rule.flag("aboveAverage", true),
            or_equal: rule.flag("equalAverage", false),
            deviations: rule.index("stdDev").unwrap_or(0).min(3) as u32,
        },
        "duplicateValues" => CondKind::Duplicates { unique: false },
        "uniqueValues" => CondKind::Duplicates { unique: true },
        "containsText" => CondKind::Text("contains".into(), text()),
        "notContainsText" => CondKind::Text("notContains".into(), text()),
        "beginsWith" | "endsWith" => CondKind::Text(kind, text()),
        "containsBlanks" => CondKind::Blanks(true),
        "notContainsBlanks" => CondKind::Blanks(false),
        "containsErrors" => CondKind::Errors(true),
        "notContainsErrors" => CondKind::Errors(false),
        // Files store the matching formula next to rules such as "last week".
        _ => match formulas.into_iter().next() {
            Some(formula) => CondKind::Expression(formula),
            None => CondKind::Other(kind),
        },
    }
}

fn read_rules(root: &Element, palette: &Palette, changes: &[StyleChange], sheet: &mut Sheet) {
    for block in root.all("conditionalFormatting").take(MAX_LIST) {
        let areas = areas(&block.attr("sqref").unwrap_or_default());
        for rule in block.all("cfRule").take(1000) {
            sheet.conditional.push(CondRule {
                areas: areas.clone(),
                kind: read_condition(rule, palette),
                priority: rule.number("priority").unwrap_or(0.0) as i64,
                stop: rule.flag("stopIfTrue", false),
                change: rule
                    .index("dxfId")
                    .and_then(|i| changes.get(i))
                    .cloned()
                    .unwrap_or_default(),
            });
        }
    }
    // Rules that refer to other sheets are only in the extension list.
    root.walk(&mut |e| {
        if e.local() != "conditionalFormatting" || e.prefix() == root.prefix() {
            return;
        }
        for rule in e.elements().filter(|r| r.local() == "cfRule") {
            let kind = rule.attr("type").unwrap_or_default();
            // Data bars are there a second time with more settings.
            if kind != "dataBar" {
                sheet.conditional.push(CondRule {
                    areas: areas(&e.child("sqref").map(Element::text).unwrap_or_default()),
                    kind: CondKind::Other(kind),
                    priority: i64::MAX,
                    stop: false,
                    change: StyleChange::default(),
                });
            }
        }
    });
    sheet.conditional.sort_by_key(|r| r.priority);
    if let Some(list) = root.child("dataValidations") {
        for rule in list.all("dataValidation").take(MAX_LIST) {
            let formula = |name: &str| rule.child(name).map(|f| from_file(&f.text()));
            let text = |name: &str| unescape_text(rule.attr(name).unwrap_or_default());
            sheet.validations.push(Validation {
                areas: areas(&rule.attr("sqref").unwrap_or_default()),
                kind: rule.attr("type").unwrap_or_else(|| "none".into()),
                operator: rule.attr("operator").unwrap_or_else(|| "between".into()),
                formula1: formula("formula1"),
                formula2: formula("formula2"),
                alert: rule.attr("errorStyle").unwrap_or_else(|| "stop".into()),
                ignore_blank: rule.flag("allowBlank", false),
                hide_dropdown: rule.flag("showDropDown", false),
                show_message: rule.flag("showInputMessage", false),
                show_error: rule.flag("showErrorMessage", false),
                title: text("promptTitle"),
                message: text("prompt"),
                error_title: text("errorTitle"),
                error: text("error"),
            });
        }
    }
}

fn read_table(root: &Element, part: &str, styles: &StyleSheet) -> Option<Table> {
    let style = root.child("tableStyleInfo");
    let flag = |name: &str| style.is_some_and(|s| s.flag(name, false));
    let columns = root.child("tableColumns")?;
    let area = Area::parse(&root.attr("ref")?)?;
    Some(Table {
        name: root.attr("displayName").or_else(|| root.attr("name"))?,
        area,
        columns: columns
            .all("tableColumn")
            .take(MAX_COLS as usize)
            .map(|c| unescape_text(c.attr("name").unwrap_or_default()))
            .collect(),
        header_rows: root.index("headerRowCount").unwrap_or(1).min(1) as u32,
        totals_rows: root.index("totalsRowCount").unwrap_or(0).min(1) as u32,
        style: style.and_then(|s| s.attr("name")),
        row_stripes: flag("showRowStripes"),
        col_stripes: flag("showColumnStripes"),
        first_column: flag("showFirstColumn"),
        last_column: flag("showLastColumn"),
        part: part.to_owned(),
        shows_filter: root.child("autoFilter").is_some(),
        totals: columns
            .all("tableColumn")
            .take(MAX_COLS as usize)
            .map(|c| c.attr("totalsRowFunction").unwrap_or_default())
            .collect(),
        filter_rules: root
            .child("autoFilter")
            .map_or_else(Vec::new, |f| read_columns(f, styles)),
        id: root.index("id").unwrap_or(0),
        column_ids: columns
            .all("tableColumn")
            .take(MAX_COLS as usize)
            .map(|c| c.index("id").unwrap_or(0))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_and_unusual_lists_give_the_same_texts() {
        const LIST: &str = r#"<?xml version="1.0"?><sst count="4"><si><t>one &amp; two</t></si><si/>
<si><t xml:space="preserve"> _x000D_</t></si><si><r><rPr><b/></rPr><t>a</t></r><r><t>b</t></r></si><si><t/></si></sst>"#;
        let styles = StyleSheet::blank(Default::default());
        let texts = |items: &[SharedText]| -> Vec<(String, usize)> {
            items
                .iter()
                .map(|i| (i.text.to_string(), i.runs.len()))
                .collect()
        };
        let plain = read_plain_strings(LIST, &styles).unwrap();
        let wanted = [("one & two", 0), ("", 0), (" \r", 0), ("ab", 2), ("", 0)];
        assert_eq!(texts(&plain), wanted.map(|(t, runs)| (t.to_owned(), runs)));
        for at in 0..LIST.len() {
            for new in ["", "<", ">", "\"", "/", " ", "<si>", "</t>", "&"] {
                let text = format!("{}{new}{}", &LIST[..at], &LIST[at + 1..]);
                if let Some(plain) = read_plain_strings(&text, &styles)
                    && let Ok(any) = read_any_strings(&text, &styles)
                {
                    assert_eq!(texts(&plain), texts(&any), "{text}");
                }
            }
        }
    }
}
