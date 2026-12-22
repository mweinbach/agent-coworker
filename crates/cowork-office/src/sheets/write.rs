//! Makes new .xlsx files: an empty one to build on, and copies of workbooks read from other formats.

use super::edit::format_number;
use super::formula::rewrite::{quote_sheet, to_file};
use super::model::{Area, CellFill, Sheet, Style, Theme, Value, Visibility, Workbook, cell_name};
use super::package::{Package, RELATIONSHIPS};
use super::rows::Block;
use super::sheet_xml::text_element;
use super::styles::{Change, StylePatch, StyleSheet, to_hex};
use super::xml::{Document, Element, escape};

const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const TYPES: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml";

/// The colors and fonts of a new workbook.
pub fn new_theme() -> Theme {
    Theme {
        colors: [
            [255, 255, 255],
            [0, 0, 0],
            [0xE7, 0xE6, 0xE6],
            [0x44, 0x54, 0x6A],
            [0x44, 0x72, 0xC4],
            [0xED, 0x7D, 0x31],
            [0xA5, 0xA5, 0xA5],
            [0xFF, 0xC0, 0x00],
            [0x5B, 0x9B, 0xD5],
            [0x70, 0xAD, 0x47],
            [0x05, 0x63, 0xC1],
            [0x95, 0x4F, 0x72],
        ],
        ..Theme::default()
    }
}

pub fn theme_xml(theme: &Theme) -> String {
    const NAMES: [(&str, usize); 12] = [
        ("dk1", 1),
        ("lt1", 0),
        ("dk2", 3),
        ("lt2", 2),
        ("accent1", 4),
        ("accent2", 5),
        ("accent3", 6),
        ("accent4", 7),
        ("accent5", 8),
        ("accent6", 9),
        ("hlink", 10),
        ("folHlink", 11),
    ];
    let colors: String = NAMES
        .iter()
        .map(|(name, i)| {
            format!(
                "<a:{name}><a:srgbClr val=\"{}\"/></a:{name}>",
                &to_hex(theme.colors[*i])[1..]
            )
        })
        .collect();
    let font = |name: &str| {
        format!(
            "<a:latin typeface=\"{}\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/>",
            escape(name)
        )
    };
    let fill = "<a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>";
    let line = |w: u32| format!("<a:ln w=\"{w}\">{fill}</a:ln>");
    let effect = "<a:effectStyle><a:effectLst/></a:effectStyle>";
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<a:theme xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" name=\"Office Theme\"><a:themeElements><a:clrScheme name=\"Office\">{colors}</a:clrScheme><a:fontScheme name=\"Office\"><a:majorFont>{}</a:majorFont><a:minorFont>{}</a:minorFont></a:fontScheme><a:fmtScheme name=\"Office\"><a:fillStyleLst>{fill}{fill}{fill}</a:fillStyleLst><a:lnStyleLst>{}{}{}</a:lnStyleLst><a:effectStyleLst>{effect}{effect}{effect}</a:effectStyleLst><a:bgFillStyleLst>{fill}{fill}{fill}</a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>",
        font(&theme.major_font),
        font(&theme.minor_font),
        line(6350),
        line(12_700),
        line(19_050),
    )
}

/// An .xlsx with empty sheets.
pub fn blank_xlsx(sheets: &[String]) -> Result<Vec<u8>, String> {
    let mut book = Workbook::new(super::model::FileKind::Xlsx);
    book.theme = new_theme();
    for name in sheets {
        book.sheets.push(Sheet {
            name: name.clone(),
            ..Sheet::default()
        });
    }
    to_xlsx(&book)
}

fn style_patch(style: &Style) -> StylePatch {
    let color = |color: Option<[u8; 3]>| color.map_or(Change::Keep, Change::Set);
    let edge = |edge: Option<super::model::Edge>| edge.map_or(Change::Keep, Change::Set);
    let font = &style.font;
    StylePatch {
        bold: Some(font.bold),
        italic: Some(font.italic),
        underline: Some(font.underline),
        strike: Some(font.strike),
        font: Some(font.name.to_string()),
        size: Some(f64::from((font.size * 100.0).round()) / 100.0),
        color: color(font.color),
        fill: color(style.fill.as_ref().and_then(CellFill::color)),
        number_format: Some(style.number_format.to_string()),
        horizontal: Some(style.align.horizontal),
        vertical: Some(style.align.vertical),
        wrap: Some(style.align.wrap),
        shrink: Some(style.align.shrink),
        indent: Some(style.align.indent),
        rotation: Some(style.align.rotation),
        script: Some(font.script.signum()).filter(|s| *s != 0),
        locked: style.unlocked.then_some(false),
        hides_formula: style.hides_formula.then_some(true),
        pattern: None,
        gradient: None,
        left: edge(style.borders.left),
        right: edge(style.borders.right),
        top: edge(style.borders.top),
        bottom: edge(style.borders.bottom),
    }
}

/// A workbook as a new .xlsx, with its values, formulas, looks, and sizes. Pictures, charts, and
/// other things on top of the cells are not part of it.
pub fn to_xlsx(book: &Workbook) -> Result<Vec<u8>, String> {
    let mut package = Package::empty();
    let xml = |part: &str| {
        format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n{part}")
    };
    package.set(
        "[Content_Types].xml",
        xml("<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/></Types>"),
    );
    package.add_relationship("", "officeDocument", "xl/workbook.xml")?;
    let owner = "xl/workbook.xml";

    let mut styles = StyleSheet::blank(book.theme.clone());
    let mut numbers = Vec::with_capacity(book.styles.len());
    for (i, style) in book.styles.iter().enumerate() {
        let is_default = i == 0 && *style == Style::default();
        numbers.push(if is_default {
            0
        } else {
            styles.patched(0, &style_patch(style))?
        });
    }

    let mut root = Element::new("workbook")
        .with("xmlns", MAIN)
        .with("xmlns:r", RELATIONSHIPS);
    root.push(if book.date1904 {
        Element::new("workbookPr").with("date1904", 1)
    } else {
        Element::new("workbookPr")
    });
    root.push(
        Element::new("bookViews")
            .with_child(Element::new("workbookView").with("activeTab", book.active)),
    );
    let mut list = Element::new("sheets");
    let mut names = Element::new("definedNames");
    for (i, sheet) in book.sheets.iter().enumerate() {
        let part = format!("xl/worksheets/sheet{}.xml", i + 1);
        package.add_part(
            &part,
            &format!("{TYPES}.worksheet+xml"),
            sheet_xml(book, sheet, i, &numbers),
        )?;
        let id = package.add_relationship(owner, "worksheet", &part)?;
        let mut entry = Element::new("sheet")
            .with("name", &sheet.name)
            .with("sheetId", i + 1);
        match sheet.visibility {
            Visibility::Visible => {}
            Visibility::Hidden => entry.set_attr("state", "hidden"),
            Visibility::VeryHidden => entry.set_attr("state", "veryHidden"),
        }
        list.push(entry.with("r:id", id));
        if let Some(filter) = sheet.auto_filter {
            let corner = |r: u32, c: u32| format!("${}${}", super::model::col_name(c), r + 1);
            let target = format!(
                "{}!{}:{}",
                quote_sheet(&sheet.name),
                corner(filter.top, filter.left),
                corner(filter.bottom, filter.right)
            );
            let name = Element::new("definedName").with("name", "_xlnm._FilterDatabase");
            names.push(
                name.with("localSheetId", i)
                    .with("hidden", 1)
                    .with_text(&target),
            );
        }
    }
    root.push(list);
    for name in &book.names {
        if name.name.starts_with("_xlnm._FilterDatabase") {
            continue;
        }
        let mut entry = Element::new("definedName").with("name", &name.name);
        if let Some(sheet) = name.sheet {
            entry.set_attr("localSheetId", &sheet.to_string());
        }
        if name.hidden {
            entry.set_attr("hidden", "1");
        }
        names.push(entry.with_text(&to_file(&name.formula, None)));
    }
    if !names.children.is_empty() {
        root.push(names);
    }
    root.push(
        Element::new("calcPr")
            .with("calcId", 191_029)
            .with("fullCalcOnLoad", 1),
    );
    package.add_part(
        owner,
        &format!("{TYPES}.sheet.main+xml"),
        Document::new(root).to_xml(),
    )?;
    package.add_part(
        "xl/styles.xml",
        &format!("{TYPES}.styles+xml"),
        styles.doc.to_xml(),
    )?;
    package.add_relationship(owner, "styles", "xl/styles.xml")?;
    package.add_part(
        "xl/theme/theme1.xml",
        "application/vnd.openxmlformats-officedocument.theme+xml",
        theme_xml(&book.theme),
    )?;
    package.add_relationship(owner, "theme", "xl/theme/theme1.xml")?;
    package.save()
}

fn sheet_xml(book: &Workbook, sheet: &Sheet, index: usize, styles: &[u32]) -> String {
    let style = |i: u32| styles.get(i as usize).copied().unwrap_or(0);
    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<worksheet xmlns=\"{MAIN}\" xmlns:r=\"{RELATIONSHIPS}\">"
    );
    if let Some(color) = sheet.tab_color {
        let tab = Element::new("tabColor").with("rgb", format!("FF{}", &to_hex(color)[1..]));
        Element::new("sheetPr").with_child(tab).write(&mut out);
    }
    Element::new("dimension")
        .with("ref", sheet.stored_area().unwrap_or_default())
        .write(&mut out);
    let mut view = Element::new("sheetView");
    if sheet.hide_gridlines {
        view.set_attr("showGridLines", "0");
    }
    if sheet.right_to_left {
        view.set_attr("rightToLeft", "1");
    }
    if index == book.active {
        view.set_attr("tabSelected", "1");
    }
    view.set_attr("workbookViewId", "0");
    let (rows, cols) = sheet.freeze;
    if (rows, cols) != (0, 0) {
        let active = match (rows, cols) {
            (0, _) => "topRight",
            (_, 0) => "bottomLeft",
            _ => "bottomRight",
        };
        let mut pane = Element::new("pane");
        if cols > 0 {
            pane.set_attr("xSplit", &cols.to_string());
        }
        if rows > 0 {
            pane.set_attr("ySplit", &rows.to_string());
        }
        view.push(
            pane.with("topLeftCell", cell_name(rows, cols))
                .with("activePane", active)
                .with("state", "frozen"),
        );
    }
    Element::new("sheetViews").with_child(view).write(&mut out);
    let mut format = Element::new("sheetFormatPr");
    if let Some(width) = sheet.default_col_width {
        format.set_attr("defaultColWidth", &width.to_string());
    }
    format.set_attr(
        "defaultRowHeight",
        &sheet.default_row_height.unwrap_or(15.0).to_string(),
    );
    format.write(&mut out);
    let mut cols = Element::new("cols");
    for span in &sheet.columns {
        let width = span
            .width
            .or(sheet.default_col_width)
            .unwrap_or(super::model::DEFAULT_COLUMN_CHARS);
        let mut col = Element::new("col")
            .with("min", span.first + 1)
            .with("max", span.last + 1)
            .with("width", width);
        if let Some(own) = span.style.map(style).filter(|s| *s > 0) {
            col.set_attr("style", &own.to_string());
        }
        if span.hidden {
            col.set_attr("hidden", "1");
        }
        if span.level > 0 {
            col.set_attr("outlineLevel", &span.level.to_string());
        }
        if span.collapsed {
            col.set_attr("collapsed", "1");
        }
        if span.width.is_some() {
            col.set_attr("customWidth", "1");
        }
        cols.push(col);
    }
    if !cols.children.is_empty() {
        cols.write(&mut out);
    }
    out.push_str("<sheetData>");
    let blocks = sheet.rows.blocks();
    for text in crate::parallel::map(blocks, |block| rows_xml(sheet, block, styles)) {
        out.push_str(&text);
    }
    out.push_str("</sheetData>");
    if let Some(filter) = sheet.auto_filter {
        Element::new("autoFilter")
            .with("ref", filter)
            .write(&mut out);
    }
    let mut merges = Element::new("mergeCells").with("count", sheet.merges.len());
    let areas: Vec<Area> = sheet.merges.clone();
    areas
        .iter()
        .for_each(|m| merges.push(Element::new("mergeCell").with("ref", m)));
    if !areas.is_empty() {
        merges.write(&mut out);
    }
    let [left, right, top, bottom] = sheet.page.margins;
    Element::new("pageMargins")
        .with("left", left)
        .with("right", right)
        .with("top", top)
        .with("bottom", bottom)
        .with("header", 0.3)
        .with("footer", 0.3)
        .write(&mut out);
    let mut page = Element::new("pageSetup").with("paperSize", sheet.page.paper);
    page.set_attr(
        "orientation",
        if sheet.page.landscape {
            "landscape"
        } else {
            "portrait"
        },
    );
    page.write(&mut out);
    out.push_str("</worksheet>");
    out
}

fn rows_xml(sheet: &Sheet, block: &Block, styles: &[u32]) -> String {
    let style = |i: u32| styles.get(i as usize).copied().unwrap_or(0);
    let mut out = String::with_capacity(block.len() * 128);
    for (row, data) in block.rows() {
        out.push_str(&format!("<row r=\"{}\"", row + 1));
        if let Some(own) = data.style.map(style) {
            out.push_str(&format!(" s=\"{own}\" customFormat=\"1\""));
        }
        if let Some(height) = data.height {
            out.push_str(&format!(" ht=\"{height}\""));
        }
        if data.custom_height {
            out.push_str(" customHeight=\"1\"");
        }
        if data.hidden {
            out.push_str(" hidden=\"1\"");
        }
        if data.level > 0 {
            out.push_str(&format!(" outlineLevel=\"{}\"", data.level));
        }
        if data.collapsed {
            out.push_str(" collapsed=\"1\"");
        }
        out.push('>');
        for (col, cell) in &data.cells {
            out.push_str(&format!("<c r=\"{}\"", cell_name(row, *col)));
            let own = style(cell.style);
            if own > 0 {
                out.push_str(&format!(" s=\"{own}\""));
            }
            let kind = match &cell.value {
                Value::Empty | Value::Number(_) => "",
                Value::Bool(_) => " t=\"b\"",
                Value::Error(_) => " t=\"e\"",
                Value::Text(_) if cell.formula.is_some() => " t=\"str\"",
                Value::Text(_) => " t=\"inlineStr\"",
            };
            out.push_str(kind);
            out.push('>');
            if let Some(formula) = &cell.formula {
                let mut f = Element::new("f");
                if let Some(area) = cell.array() {
                    f.set_attr("t", "array");
                    f.set_attr("ref", &area.to_string());
                }
                let table = sheet.tables.iter().find(|t| t.area.contains(row, *col));
                let text = to_file(formula, table.map(|t| t.name.as_str()));
                f.with_text(&text).write(&mut out);
            }
            match &cell.value {
                Value::Empty => {}
                Value::Number(v) => out.push_str(&format!("<v>{}</v>", format_number(*v))),
                Value::Bool(v) => out.push_str(&format!("<v>{}</v>", u8::from(*v))),
                Value::Error(error) => out.push_str(&format!("<v>{}</v>", error.as_str())),
                Value::Text(text) if cell.formula.is_some() => {
                    text_element("v".into(), text).write(&mut out);
                }
                Value::Text(text) => {
                    out.push_str("<is>");
                    text_element("t".into(), text).write(&mut out);
                    out.push_str("</is>");
                }
            }
            out.push_str("</c>");
        }
        out.push_str("</row>");
    }
    out
}
