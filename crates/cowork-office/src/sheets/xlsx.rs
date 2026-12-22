//! Reads an .xlsx into the workbook model, and keeps its parts at hand for editing.

use std::collections::HashMap;
use std::sync::Arc;

use super::drawings::{read_comments, read_drawings};
use super::formula::rewrite::{copy_shift, from_file, inside_table};
use super::model::{
    Area, Cell, ColumnSpan, CondKind, CondRule, CondValue, DefinedName, ErrorKind, FileKind,
    MAX_COLS, MAX_ROWS, PageSetup, RichRun, Row, Sheet, StyleChange, Table, Validation, Value,
    Visibility, Workbook,
};
use super::package::{Package, Relationship};
use super::sheet_xml::SheetXml;
use super::styles::{Palette, StyleSheet, read_theme};
use super::xml::{Document, Element};

/// Cells read from one workbook.
pub const MAX_CELLS: usize = 3_000_000;
const MAX_SHEETS: usize = 1_000;
const MAX_STRINGS: usize = 4_000_000;
/// Shared formulas are short in the file and long once each cell has its own.
const MAX_SHARED_FORMULA_BYTES: usize = 64 << 20;
const MAX_LIST: usize = 100_000;

pub struct SheetFile {
    pub name: String,
    pub visibility: Visibility,
    pub part: String,
    /// Missing for sheets that hold only a chart or a macro.
    pub xml: Option<SheetXml>,
}

#[derive(Debug, Clone, Default)]
pub struct SharedText {
    pub text: Arc<str>,
    pub runs: Vec<RichRun>,
}

/// An open .xlsx: its package and the parts that nearly every change touches.
pub struct XlsxFile<'a> {
    pub package: Package<'a>,
    pub workbook_part: String,
    pub workbook: Document,
    pub styles_part: String,
    pub styles: StyleSheet,
    pub strings_part: Option<String>,
    pub strings: Vec<SharedText>,
    pub sheets: Vec<SheetFile>,
    pub truncated: bool,
}

/// Turns `_x000D_` and its like back into the characters XML cannot hold.
pub fn unescape_text(text: String) -> String {
    if !text.contains("_x") {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(at) = rest.find("_x") {
        out.push_str(&rest[..at]);
        let code = rest.get(at + 2..at + 7).filter(|c| c.ends_with('_'));
        let c = code
            .and_then(|c| u32::from_str_radix(&c[..4], 16).ok())
            .and_then(char::from_u32);
        match c {
            Some(c) => {
                out.push(c);
                rest = &rest[at + 7..];
            }
            None => {
                out.push_str("_x");
                rest = &rest[at + 2..];
            }
        }
    }
    out + rest
}

/// The text of a string item, and its runs when parts of it look different.
fn read_text_item(e: &Element, styles: &StyleSheet) -> SharedText {
    let mut runs = Vec::new();
    let mut plain = String::new();
    for child in e.elements() {
        match child.local() {
            "t" => plain.push_str(&child.text()),
            "r" => {
                let text = unescape_text(child.child("t").map(Element::text).unwrap_or_default());
                plain.push_str(&text);
                runs.push(RichRun {
                    text,
                    font: child.child("rPr").map(|f| styles.read_font(f)),
                });
            }
            _ => {}
        }
    }
    if runs.is_empty() {
        plain = unescape_text(plain);
    }
    if runs.iter().all(|r: &RichRun| r.font.is_none()) {
        runs.clear();
    }
    SharedText {
        text: plain.into(),
        runs,
    }
}

fn read_strings(text: &str, styles: &StyleSheet) -> Result<Vec<SharedText>, String> {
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
            return Err("The workbook has too many texts.".into());
        }
    }
    Ok(items)
}

fn find_kind<'r>(links: &'r [Relationship], kind: &str) -> Option<&'r Relationship> {
    links.iter().find(|r| r.kind == kind && !r.external)
}

impl<'a> XlsxFile<'a> {
    pub fn open(bytes: &'a [u8]) -> Result<Self, String> {
        Self::from_package(Package::open(bytes)?)
    }

    pub fn from_package(mut package: Package<'a>) -> Result<Self, String> {
        let root_links = package.relationships("")?;
        let workbook_part = find_kind(&root_links, "officeDocument")
            .map(|r| r.target.clone())
            .filter(|part| package.contains(part))
            .unwrap_or_else(|| "xl/workbook.xml".into());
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
        let strings = match &strings_part {
            Some(part) => match package.text(part)? {
                Some(text) => read_strings(&text, &styles)?,
                None => Vec::new(),
            },
            None => Vec::new(),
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
        file.open_sheets(&links)?;
        Ok(file)
    }

    fn open_sheets(&mut self, links: &[Relationship]) -> Result<(), String> {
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
            let xml = match self.package.text(&part)? {
                Some(text) if is_grid => {
                    let (xml, truncated) = SheetXml::parse(text, left)
                        .map_err(|e| format!("Sheet \"{name}\": {e}"))?;
                    left -= xml
                        .rows
                        .values()
                        .map(|r| r.cells.len())
                        .sum::<usize>()
                        .min(left);
                    self.truncated |= truncated;
                    Some(xml)
                }
                _ => None,
            };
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
                    })
                })
                .collect();
        }
        book.theme = self.styles.palette.theme.clone();
        book.styles = self.styles.cell_styles();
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
                    let result = self.read_sheet(&xml, &mut sheet, &changes, &mut book.notes);
                    self.sheets[index].xml = Some(xml);
                    result?;
                }
                None => {
                    let part = sheet.part.clone();
                    self.read_parts(&part, &mut sheet, &mut book.notes)?;
                    if sheet.drawings.is_empty() {
                        book.notes
                            .push(format!("Sheet \"{}\" is not a grid of cells.", sheet.name));
                    }
                }
            }
            book.sheets.push(sheet);
        }
        if self.truncated {
            book.notes
                .push(format!("Only the first {MAX_CELLS} cells were read."));
        }
        Ok(book)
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
        let date1904 = self.date1904();
        read_cells(xml, &self.strings, &self.styles, date1904, sheet, notes);
        let part = sheet.part.clone();
        self.read_parts(&part, sheet, notes)?;
        leave_out_tables(sheet);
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
            }
        }
        Ok(())
    }

    /// Tables, drawings, and comments, which have parts of their own.
    fn read_parts(
        &mut self,
        part: &str,
        sheet: &mut Sheet,
        notes: &mut Vec<String>,
    ) -> Result<(), String> {
        for link in self.package.relationships(part)? {
            if link.external {
                continue;
            }
            match link.kind.as_str() {
                "table" => {
                    if let Some(doc) = self.package.document(&link.target)?
                        && let Some(table) = read_table(&doc.root, &link.target)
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
                "pivotTable" => notes.push(format!(
                    "Sheet \"{}\" has a pivot table. Its cells show the values from its last update.",
                    sheet.name
                )),
                _ => {}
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

fn read_settings(root: &Element, palette: &Palette, sheet: &mut Sheet) {
    if let Some(view) = root.path(&["sheetViews", "sheetView"]) {
        sheet.hide_gridlines = !view.flag("showGridLines", true);
        sheet.right_to_left = view.flag("rightToLeft", false);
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
    }
    if let Some(options) = root.child("printOptions") {
        page.gridlines = options.flag("gridLines", false);
        page.headings = options.flag("headings", false);
        page.center_horizontally = options.flag("horizontalCentered", false);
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
            sheet.validations.push(Validation {
                areas: areas(&rule.attr("sqref").unwrap_or_default()),
                kind: rule.attr("type").unwrap_or_else(|| "none".into()),
                operator: rule.attr("operator").unwrap_or_else(|| "between".into()),
                formula1: formula("formula1"),
                formula2: formula("formula2"),
            });
        }
    }
}

fn read_table(root: &Element, part: &str) -> Option<Table> {
    let style = root.child("tableStyleInfo");
    let flag = |name: &str| style.is_some_and(|s| s.flag(name, false));
    let columns = root.child("tableColumns")?;
    Some(Table {
        name: root.attr("displayName").or_else(|| root.attr("name"))?,
        area: Area::parse(&root.attr("ref")?)?,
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
    })
}

/// A formula shared by several cells: where it was written, and its text.
type Shared = HashMap<String, (u32, u32, String)>;

fn read_cells(
    xml: &SheetXml,
    strings: &[SharedText],
    styles: &StyleSheet,
    date1904: bool,
    sheet: &mut Sheet,
    notes: &mut Vec<String>,
) {
    let mut shared = Shared::new();
    let mut followers: Vec<(u32, u32, String)> = Vec::new();
    for (&index, data) in &xml.rows {
        let e = &data.element;
        let mut row = Row {
            height: points(e, "ht"),
            custom_height: e.flag("customHeight", false),
            hidden: e.flag("hidden", false),
            style: e
                .flag("customFormat", false)
                .then(|| e.index("s").map(|s| s as u32))
                .flatten(),
            cells: Vec::with_capacity(data.cells.len()),
        };
        for &col in data.cells.keys() {
            let Some(e) = xml.cell(index, col) else {
                continue;
            };
            let mut cell = read_cell(&e, strings, styles, date1904);
            if let Some(f) = e.child("f") {
                read_formula(f, &e, (index, col), &mut cell, &mut shared, &mut followers);
            }
            row.cells.push((col, cell));
        }
        sheet.rows.insert(index, row);
    }
    let mut bytes = 0;
    for (row, col, id) in followers {
        let Some((top, left, text)) = shared.get(&id) else {
            continue;
        };
        bytes += text.len();
        if bytes > MAX_SHARED_FORMULA_BYTES {
            notes.push(format!(
                "Sheet \"{}\" has too many formulas. Some show only their value.",
                sheet.name
            ));
            break;
        }
        let shift = |a: u32, b: u32| i64::from(a) - i64::from(b);
        let formula = copy_shift(text, shift(row, *top), shift(col, *left));
        sheet.cell_mut(row, col).formula = Some(formula.into());
    }
}

/// Formulas inside a table leave out its name when they mean their own row, as in `[@Price]`.
fn leave_out_tables(sheet: &mut Sheet) {
    for table in &sheet.tables {
        let area = table.area;
        for (_, row) in sheet.rows.range_mut(area.top..=area.bottom) {
            for (col, cell) in &mut row.cells {
                if (area.left..=area.right).contains(col)
                    && let Some(formula) = cell.formula.as_mut().filter(|f| f.contains("[@"))
                {
                    *formula = inside_table(formula, &table.name).into();
                }
            }
        }
    }
}

fn read_formula(
    f: &Element,
    cell: &Element,
    (row, col): (u32, u32),
    out: &mut Cell,
    shared: &mut Shared,
    followers: &mut Vec<(u32, u32, String)>,
) {
    let text = f.text();
    let text = from_file(text.trim().trim_start_matches('='));
    let area = f.attr("ref").and_then(|r| Area::parse(&r));
    match f.attr("t").as_deref() {
        Some("shared") => {
            let id = f.attr("si").unwrap_or_default();
            if text.is_empty() {
                followers.push((row, col, id));
                return;
            }
            shared.insert(id, (row, col, text.clone()));
        }
        Some("array") => {
            let extra = out.extra_mut();
            extra.array = Some(
                area.filter(|a| a.contains(row, col))
                    .unwrap_or(Area::cell(row, col)),
            );
            extra.spills = cell.attr("cm").is_some();
        }
        Some("dataTable") => {
            let input = |name: &str| f.attr(name).unwrap_or_default();
            let (first, second) = (input("r1"), input("r2"));
            let formula = if f.flag("dt2D", false) {
                format!("TABLE({first},{second})")
            } else if f.flag("dtr", false) {
                format!("TABLE({first},)")
            } else {
                format!("TABLE(,{first})")
            };
            out.formula = Some(formula.into());
            return;
        }
        _ => {}
    }
    if !text.is_empty() {
        out.formula = Some(text.into());
    }
}

fn read_cell(e: &Element, strings: &[SharedText], styles: &StyleSheet, date1904: bool) -> Cell {
    let mut cell = Cell {
        style: e.index("s").unwrap_or(0) as u32,
        ..Cell::default()
    };
    let raw = e.child("v").map(Element::text);
    let mut take = |item: &SharedText| {
        if !item.runs.is_empty() {
            cell.extra_mut().rich = item.runs.clone();
        }
        cell.value = Value::Text(item.text.clone());
    };
    match (e.attr("t").as_deref(), raw) {
        (Some("inlineStr"), _) => {
            if let Some(text) = e.child("is") {
                take(&read_text_item(text, styles));
            }
        }
        (Some("s"), Some(raw)) => {
            if let Some(item) = raw
                .trim()
                .parse::<usize>()
                .ok()
                .and_then(|i| strings.get(i))
            {
                take(item);
            }
        }
        (Some("str"), raw) => {
            if raw.is_some() || e.child("f").is_some() {
                cell.value = Value::text(unescape_text(raw.unwrap_or_default()));
            }
        }
        (_, None) => {}
        (Some("b"), Some(raw)) => cell.value = Value::Bool(matches!(raw.trim(), "1" | "true")),
        (Some("e"), Some(raw)) => {
            cell.value = match ErrorKind::parse(raw.trim()) {
                Some(error) => Value::Error(error),
                None => Value::text(raw),
            };
        }
        (Some("d"), Some(raw)) => {
            let text = raw.trim().trim_end_matches('Z');
            cell.value = match super::input::parse_date_time(text, date1904) {
                Some((serial, _)) => Value::Number(serial),
                None => Value::text(raw),
            };
        }
        (_, Some(raw)) => {
            let raw = raw.trim();
            cell.value = match raw.parse::<f64>() {
                Ok(number) if number.is_finite() => Value::Number(number),
                _ if raw.is_empty() => Value::Empty,
                _ => Value::text(raw),
            };
        }
    }
    cell
}
