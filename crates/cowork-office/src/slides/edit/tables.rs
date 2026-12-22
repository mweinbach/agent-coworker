//! Tables: adding them, and changing cells, rows, and columns.

use serde_json::{Value, json};

use super::pages::part_with;
use super::shapes::{LineFormat, frame};
use super::words::{clear_text, format_all, write_text};
use super::{Args, Editor, Named};
use crate::render::Rect;
use crate::slides::table::{MEDIUM_STYLE, PLAIN_GRID};
use crate::slides::xml::{Element, Node, snippet};

const MAX_ROWS: usize = 500;
const MAX_COLUMNS: usize = 100;

const NO_STYLE: &str = "{2D5ABB26-0587-4C30-8999-92F81FD0307C}";
/// This program's own style, stored in the file when used: a ruled header and thin lines.
const MINIMAL_STYLE: &str = "{8C6B2F1E-3D47-4A5B-9E60-7A1D5C2B4F93}";
const MINIMAL_XML: &str = r#"<a:tblStyle styleId="{8C6B2F1E-3D47-4A5B-9E60-7A1D5C2B4F93}" styleName="Minimal"><a:wholeTbl><a:tcTxStyle><a:fontRef idx="minor"/><a:schemeClr val="tx1"/></a:tcTxStyle><a:tcStyle><a:tcBdr><a:bottom><a:ln w="9525"><a:solidFill><a:schemeClr val="tx1"><a:alpha val="30000"/></a:schemeClr></a:solidFill></a:ln></a:bottom><a:insideH><a:ln w="9525"><a:solidFill><a:schemeClr val="tx1"><a:alpha val="30000"/></a:schemeClr></a:solidFill></a:ln></a:insideH></a:tcBdr></a:tcStyle></a:wholeTbl><a:band1H><a:tcStyle><a:tcBdr/><a:fill><a:solidFill><a:schemeClr val="tx1"><a:alpha val="5000"/></a:schemeClr></a:solidFill></a:fill></a:tcStyle></a:band1H><a:lastCol><a:tcTxStyle b="on"/><a:tcStyle><a:tcBdr/></a:tcStyle></a:lastCol><a:firstCol><a:tcTxStyle b="on"/><a:tcStyle><a:tcBdr/></a:tcStyle></a:firstCol><a:lastRow><a:tcTxStyle b="on"/><a:tcStyle><a:tcBdr><a:top><a:ln w="19050"><a:solidFill><a:schemeClr val="accent1"/></a:solidFill></a:ln></a:top></a:tcBdr></a:tcStyle></a:lastRow><a:firstRow><a:tcTxStyle b="on"><a:fontRef idx="minor"/><a:schemeClr val="tx1"/></a:tcTxStyle><a:tcStyle><a:tcBdr><a:bottom><a:ln w="19050"><a:solidFill><a:schemeClr val="accent1"/></a:solidFill></a:ln></a:bottom></a:tcBdr></a:tcStyle></a:firstRow></a:tblStyle>"#;

const STYLES: [&str; 4] = ["medium", "minimal", "grid", "none"];
/// Table options by the name operations use and the name in the file.
const OPTIONS: [(&str, &str); 5] = [
    ("header_row", "firstRow"),
    ("total_row", "lastRow"),
    ("first_column", "firstCol"),
    ("last_column", "lastCol"),
    ("banded_rows", "bandRow"),
];

/// Sizes the columns and rows from how they are drawn now.
pub fn scale(
    table: &mut Element,
    (columns, by_x): (&[f32], Option<f32>),
    (rows, by_y): (&[f32], Option<f32>),
) {
    if let Some(by) = by_x
        && let Some(grid) = table.child_mut("tblGrid")
    {
        for (column, width) in grid.elements_mut().filter(|e| e.is("gridCol")).zip(columns) {
            column.set("w", super::to_emu(width * by));
        }
    }
    if let Some(by) = by_y {
        for (row, height) in table.elements_mut().filter(|e| e.is("tr")).zip(rows) {
            row.set("h", super::to_emu(height * by));
        }
    }
}

fn empty_cell() -> Element {
    let mut body = Element::new("a:txBody");
    body.push(Element::new("a:bodyPr"));
    body.push(Element::new("a:lstStyle"));
    body.push(Element::new("a:p"));
    let mut cell = Element::new("a:tc");
    cell.push(body);
    cell.push(Element::new("a:tcPr"));
    cell
}

fn table_of(shape: &mut Element) -> Result<&mut Element, String> {
    shape
        .path_mut(&["graphic", "graphicData", "tbl"])
        .ok_or_else(|| "This shape is not a table.".into())
}

/// Cells by row and column, with short rows filled up.
fn take_cells(table: &mut Element) -> Vec<Vec<Element>> {
    let width = table
        .child("tblGrid")
        .map_or(0, |g| g.named("gridCol").count());
    table
        .elements_mut()
        .filter(|e| e.is("tr"))
        .map(|row| {
            let mut cells: Vec<Element> = row.named("tc").cloned().collect();
            row.remove("tc");
            cells.resize_with(width, empty_cell);
            cells
        })
        .collect()
}

fn put_cells(table: &mut Element, cells: Vec<Vec<Element>>) {
    for (row, cells) in table.elements_mut().filter(|e| e.is("tr")).zip(cells) {
        for (i, cell) in cells.into_iter().enumerate() {
            row.children.insert(i, Node::Element(cell));
        }
    }
}

fn transpose(cells: Vec<Vec<Element>>) -> Vec<Vec<Element>> {
    let width = cells.first().map_or(0, Vec::len);
    let mut out: Vec<Vec<Element>> = (0..width).map(|_| Vec::new()).collect();
    for row in cells {
        for (column, cell) in row.into_iter().enumerate() {
            out[column].push(cell);
        }
    }
    out
}

fn span(cell: &Element, name: &str) -> usize {
    cell.attr(name)
        .and_then(|v| v.parse().ok())
        .unwrap_or(1)
        .max(1)
}

fn set_span(cell: &mut Element, name: &str, value: usize) {
    if value > 1 {
        cell.set(name, value.to_string());
    } else {
        cell.unset(name);
    }
}

/// The names of the span along the lines being changed: rows, or columns when turned.
struct Along {
    span: &'static str,
    merged: &'static str,
}

const ROWS: Along = Along {
    span: "rowSpan",
    merged: "vMerge",
};
const COLUMNS: Along = Along {
    span: "gridSpan",
    merged: "hMerge",
};

/// Where the merged cell that covers this one starts.
fn origin(cells: &[Vec<Element>], line: usize, at: usize, along: &Along) -> Option<usize> {
    (0..line)
        .rev()
        .find(|i| cells[*i][at].flag(along.merged) != Some(true))
}

fn insert_lines(cells: &mut Vec<Vec<Element>>, at: usize, count: usize, along: &Along) {
    // The look comes from the line before, except that lines after a header look like the body.
    let source = if at == 0 || (at == 1 && cells.len() > 1) {
        at
    } else {
        at - 1
    };
    let mut line = Vec::new();
    for column in 0..cells[source].len() {
        let crosses = cells
            .get(at)
            .is_some_and(|next| next[column].flag(along.merged) == Some(true));
        if crosses {
            line.push(cells[at][column].clone());
            if let Some(start) = origin(cells, at, column, along) {
                let cell = &mut cells[start][column];
                let old = span(cell, along.span);
                if old > 1 {
                    set_span(cell, along.span, old + count);
                }
            }
            continue;
        }
        let mut cell = cells[source][column].clone();
        for name in ["rowSpan", "gridSpan", "hMerge", "vMerge"] {
            cell.unset(name);
        }
        if let Some(body) = cell.child_mut("txBody") {
            clear_text(body);
        }
        line.push(cell);
    }
    for _ in 0..count {
        cells.insert(at, line.clone());
    }
}

fn delete_line(cells: &mut Vec<Vec<Element>>, at: usize, along: &Along) {
    for column in 0..cells[at].len() {
        if cells[at][column].flag(along.merged) == Some(true) {
            if let Some(start) = origin(cells, at, column, along) {
                let cell = &mut cells[start][column];
                let old = span(cell, along.span);
                set_span(cell, along.span, old.saturating_sub(1));
            }
            continue;
        }
        let old = span(&cells[at][column], along.span);
        if old > 1 && at + 1 < cells.len() {
            let mut moved = cells[at][column].clone();
            set_span(&mut moved, along.span, old - 1);
            cells[at + 1][column] = moved;
        }
    }
    cells.remove(at);
}

/// Text for a cell: plain, a number, or an object with formatting.
fn cell_args(value: &Value) -> Value {
    match value {
        Value::Object(_) => value.clone(),
        Value::Null => json!({ "text": "" }),
        Value::Number(n) => json!({ "text": n.to_string() }),
        Value::Bool(b) => json!({ "text": b.to_string() }),
        other => json!({ "text": other }),
    }
}

/// Whether every cell below the first row is a number, such as "$4.1M" or "+18%".
fn is_numeric(rows: &[&Vec<Value>], column: usize) -> bool {
    let mut any = false;
    let all = rows.iter().skip(1).filter_map(|r| r.get(column)).all(|v| {
        let text = match v.get("text").unwrap_or(v) {
            Value::Number(_) => {
                any = true;
                return true;
            }
            Value::String(text) => text.trim(),
            _ => return false,
        };
        if text.is_empty() || matches!(text, "-" | "–" | "—" | "n/a") {
            return true;
        }
        any = true;
        text.contains(|c: char| c.is_ascii_digit())
            && text.chars().filter(|c| c.is_alphabetic()).count() <= 2
            && !text.contains('/')
    });
    all && any
}

impl Editor<'_> {
    /// Applies a change to a table, then makes its frame fit the new sizes.
    fn change_table<R>(
        &mut self,
        part: &str,
        id: &str,
        mut work: impl FnMut(&mut Element) -> Result<R, String>,
    ) -> Result<R, String> {
        let done = self.change(part, id, |shape| {
            let table = table_of(shape)?;
            let done = work(table)?;
            let total = |e: Option<&Element>, name: &str, attr: &str| -> f32 {
                e.into_iter()
                    .flat_map(|e| e.named(name))
                    .map(|e| super::shapes::emu_attr(e, attr))
                    .sum()
            };
            let width = total(table.child("tblGrid"), "gridCol", "w");
            let height = total(Some(table), "tr", "h");
            let ext = shape
                .ensure("p:xfrm", &["nvGraphicFramePr"])
                .ensure("a:ext", &["off"]);
            ext.set("cx", super::to_emu(width));
            ext.set("cy", super::to_emu(height));
            Ok(done)
        })?;
        Ok(done)
    }

    /// Fills one cell from `value`.
    fn write_cell(
        &mut self,
        part: &str,
        cell: &mut Element,
        args: &Args<'_>,
    ) -> Result<(), String> {
        if let Some(text) = args.get("text") {
            let text = match text {
                Value::Number(n) => Value::from(n.to_string()),
                other => other.clone(),
            };
            let words = self.read_words(part, &text, args)?;
            let body = cell.ensure("a:txBody", &[]);
            write_text(body, &words);
        } else {
            let words = self.read_words(part, &Value::from(""), args)?;
            if let Some(body) = cell.child_mut("txBody") {
                format_all(body, &words);
            }
        }
        let fill = args
            .get("fill")
            .map(|value| self.fill(part, value))
            .transpose()?;
        let border = args.get("border").map(LineFormat::read).transpose()?;
        let anchor = args.choice("vertical_align", &["top", "middle", "bottom"])?;
        let properties = cell.ensure("a:tcPr", &["txBody"]);
        if let Some(anchor) = anchor {
            properties.set(
                "anchor",
                match anchor {
                    "middle" => "ctr",
                    "bottom" => "b",
                    _ => "t",
                },
            );
        }
        if let Some(border) = border {
            let mut before = Vec::new();
            for name in ["lnL", "lnR", "lnT", "lnB"] {
                border.write(properties.ensure(&format!("a:{name}"), &before));
                before.push(name);
            }
        }
        if let Some(fill) = fill {
            properties.remove_any(&[
                "noFill",
                "solidFill",
                "gradFill",
                "blipFill",
                "pattFill",
                "grpFill",
            ]);
            properties.insert_after(
                &["lnL", "lnR", "lnT", "lnB", "lnTlToBr", "lnBlToTr", "cell3D"],
                fill,
            );
        }
        Ok(())
    }

    /// Writes style, options, and sizes that cover the whole table.
    fn table_options(&mut self, table: &mut Element, args: &Args<'_>) -> Result<bool, String> {
        let mut changed = false;
        if let Some(style) = args.choice("style", &STYLES)? {
            let id = match style {
                "medium" => MEDIUM_STYLE,
                "grid" => PLAIN_GRID,
                "none" => NO_STYLE,
                _ => {
                    self.keep_minimal_style()?;
                    MINIMAL_STYLE
                }
            };
            let properties = table.ensure("a:tblPr", &[]);
            properties.remove_any(&["tableStyleId", "tableStyle"]);
            let e = properties.insert_after(
                &[
                    "noFill",
                    "solidFill",
                    "gradFill",
                    "blipFill",
                    "pattFill",
                    "grpFill",
                    "effectLst",
                    "effectDag",
                ],
                Element::new("a:tableStyleId"),
            );
            e.set_text(id);
            changed = true;
        }
        for (name, own) in OPTIONS {
            if let Some(on) = args.flag(name)? {
                table
                    .ensure("a:tblPr", &[])
                    .set(own, if on { "1" } else { "0" });
                changed = true;
            }
        }
        for (key, attr) in [("column_widths", "w"), ("row_heights", "h")] {
            let Some(sizes) = args.list(key)? else {
                continue;
            };
            let sizes: Vec<f32> = sizes
                .iter()
                .map(|v| {
                    v.as_f64()
                        .filter(|v| (1.0..=20_000.0).contains(v))
                        .map(|v| v as f32)
                })
                .collect::<Option<_>>()
                .ok_or_else(|| format!("'{key}' must be a list of lengths in points."))?;
            let targets: Vec<&mut Element> = if attr == "w" {
                table
                    .child_mut("tblGrid")
                    .into_iter()
                    .flat_map(|g| g.elements_mut())
                    .filter(|e| e.is("gridCol"))
                    .collect()
            } else {
                table.elements_mut().filter(|e| e.is("tr")).collect()
            };
            if sizes.len() != targets.len() {
                return Err(format!(
                    "'{key}' has {} values, but the table has {}.",
                    sizes.len(),
                    targets.len()
                ));
            }
            for (target, size) in targets.into_iter().zip(sizes) {
                target.set(attr, super::to_emu(size));
            }
            changed = true;
        }
        Ok(changed)
    }

    fn keep_minimal_style(&mut self) -> Result<(), String> {
        let main = self.deck.main.clone();
        let part = match self.deck.package.related(&main, "tableStyles") {
            Some(part) => part,
            None => {
                let source = format!(
                    r#"<a:tblStyleLst xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" def="{MEDIUM_STYLE}"/>"#
                );
                part_with(
                    &mut self.deck.package,
                    "ppt/tableStyles.xml",
                    "application/vnd.openxmlformats-officedocument.presentationml.tableStyles+xml",
                    &source,
                )?;
                self.deck
                    .package
                    .relate(&main, "tableStyles", "ppt/tableStyles.xml")?;
                "ppt/tableStyles.xml".to_owned()
            }
        };
        let root = self.root(&part)?;
        if !root
            .named("tblStyle")
            .any(|s| s.attr("styleId") == Some(MINIMAL_STYLE))
        {
            root.push(snippet(MINIMAL_XML)?);
        }
        Ok(())
    }

    pub(super) fn add_table(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (_, slide) = self.slide(args)?;
        let part = slide.part;
        let rows = args
            .list("rows")?
            .filter(|r| !r.is_empty())
            .ok_or("'rows' must be a list of rows, each a list of cells.")?;
        let rows: Vec<&Vec<Value>> = rows
            .iter()
            .map(|r| r.as_array().ok_or("Each row must be a list of cells."))
            .collect::<Result<_, _>>()?;
        let count = rows.iter().map(|r| r.len()).max().unwrap_or(0);
        if count == 0 || count > MAX_COLUMNS || rows.len() > MAX_ROWS {
            return Err(format!(
                "A table needs 1 to {MAX_COLUMNS} columns and at most {MAX_ROWS} rows."
            ));
        }
        let (page_w, page_h) = self.deck.size();
        let taken = match args.text("placeholder")? {
            Some(name) => Some((
                self.drawn(&part, name)
                    .map_err(|_| format!("There is no placeholder '{name}' on this slide."))?
                    .rect,
                name.to_owned(),
            )),
            None => None,
        };
        let area = taken
            .as_ref()
            .map_or(Rect::new(48.0, page_h * 0.25, page_w - 96.0, 0.0), |t| t.0);
        let x = args.number("x")?.unwrap_or(area.x);
        let y = args.number("y")?.unwrap_or(area.y);
        let width = args.size("width")?.unwrap_or(area.w).max(1.0);
        let size = args.number("size")?.unwrap_or(14.0);
        let least = size * 1.2 + if taken.is_some() { 16.0 } else { 10.0 };
        let row_height = args
            .size("height")?
            .map_or(least, |h| (h / rows.len() as f32).max(1.0));
        let id = self.free_id(&part)?;
        let role = match &taken {
            // The table keeps the placeholder's role, so it follows the layout.
            Some((_, old)) => self
                .peek(&part, old)?
                .elements()
                .find_map(|e| e.path(&["nvPr", "ph"]))
                .map(Element::to_xml)
                .unwrap_or_default(),
            None => String::new(),
        };
        let columns = format!(
            r#"<a:gridCol w="{}"/>"#,
            super::to_emu(width / count as f32)
        )
        .repeat(count);
        let blank = empty_cell().to_xml().repeat(count);
        let lines =
            format!(r#"<a:tr h="{}">{blank}</a:tr>"#, super::to_emu(row_height)).repeat(rows.len());
        let rect = Rect::new(x, y, width, row_height * rows.len() as f32);
        let source = format!(
            r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="{id}" name="Table {id}"/><p:cNvGraphicFramePr><a:graphicFrameLocks noGrp="1"/></p:cNvGraphicFramePr><p:nvPr>{role}</p:nvPr></p:nvGraphicFramePr>{}<a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl><a:tblPr firstRow="1" bandRow="1"><a:tableStyleId>{MEDIUM_STYLE}</a:tableStyleId></a:tblPr><a:tblGrid>{columns}</a:tblGrid>{lines}</a:tbl></a:graphicData></a:graphic></p:graphicFrame>"#,
            frame(rect).replace("a:xfrm>", "p:xfrm>")
        );
        let mut shape = snippet(&source)?;
        for (key, name) in [("name", "name"), ("alt_text", "descr")] {
            if let Some(text) = args.text(key)?
                && let Some(own) = shape.path_mut(&["nvGraphicFramePr", "cNvPr"])
            {
                own.set(name, text);
            }
        }
        // Every cell starts from the formatting given for the table.
        let shared: serde_json::Map<String, Value> = [
            "bold",
            "italic",
            "color",
            "font",
            "align",
            "vertical_align",
            "border",
        ]
        .into_iter()
        .filter_map(|key| Some((key.to_owned(), args.get(key)?.clone())))
        .chain([("size".to_owned(), json!(size))])
        .collect();
        let numeric: Vec<bool> = (0..count).map(|c| is_numeric(&rows, c)).collect();
        let table = table_of(&mut shape)?;
        self.table_options(table, args)?;
        let mut cells = take_cells(table);
        for (row, values) in rows.iter().enumerate() {
            for (column, value) in values.iter().enumerate() {
                let own = cell_args(value);
                let mut map = shared.clone();
                if numeric[column] {
                    map.entry("align").or_insert_with(|| "right".into());
                }
                map.extend(own.as_object().cloned().unwrap_or_default());
                let own = Args::new(&map);
                self.write_cell(&part, &mut cells[row][column], &own)
                    .and_then(|()| own.finish())
                    .map_err(|e| format!("Row {}, column {}: {e}", row + 1, column + 1))?;
            }
        }
        put_cells(table, cells);
        if let Some((_, old)) = &taken {
            self.remove_shape(&part, old)?;
        }
        let id = self.add(&part, shape)?;
        self.remember(args, Named::Shape(part.clone(), id.clone()))?;
        self.placed(&part, &id)
    }

    pub(super) fn set_table_cells(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (part, id) = self.shape(args)?;
        let mut shape = self.peek(&part, &id)?;
        let table = table_of(&mut shape)?;
        let mut changed = usize::from(self.table_options(table, args)?);
        let mut cells = take_cells(table);
        let (height, width) = (cells.len(), cells.first().map_or(0, Vec::len));
        let mut edits: Vec<(usize, usize, Value)> = Vec::new();
        let place = |args: &Args<'_>, key: &str| -> Result<usize, String> {
            args.count(key)?
                .filter(|n| *n > 0)
                .map(|n| n - 1)
                .ok_or_else(|| format!("'{key}' is required and counts from 1."))
        };
        for cell in args.list("cells")?.into_iter().flatten() {
            let own = Args::of(cell, "Each cell")?;
            edits.push((place(&own, "row")?, place(&own, "column")?, cell.clone()));
        }
        if let Some(values) = args.list("values")? {
            let first = |key| match args.get(key) {
                Some(_) => place(args, key),
                None => Ok(0),
            };
            let (row, column) = (first("row")?, first("column")?);
            for (r, line) in values.iter().enumerate() {
                let line = line.as_array().ok_or("'values' must be a list of rows.")?;
                for (c, value) in line.iter().enumerate() {
                    // Null leaves a cell alone.
                    if !value.is_null() {
                        edits.push((row + r, column + c, cell_args(value)));
                    }
                }
            }
        }
        for (row, column, value) in &edits {
            let cell = cells
                .get_mut(*row)
                .and_then(|r| r.get_mut(*column))
                .ok_or_else(|| {
                    format!(
                        "There is no cell in row {}, column {}. The table has {height} rows and {width} columns.",
                        row + 1,
                        column + 1
                    )
                })?;
            if cell.flag("hMerge") == Some(true) || cell.flag("vMerge") == Some(true) {
                return Err(format!(
                    "Row {}, column {} is covered by a merged cell. Change the first cell of the merged area.",
                    row + 1,
                    column + 1
                ));
            }
            let own = Args::of(value, "Each cell")?;
            own.skip("row");
            own.skip("column");
            self.write_cell(&part, cell, &own)
                .and_then(|()| own.finish())
                .map_err(|e| format!("Row {}, column {}: {e}", row + 1, column + 1))?;
            changed += 1;
        }
        if changed == 0 {
            return Err("Give 'cells' or 'values', or a table option such as 'style'.".into());
        }
        put_cells(table, cells);
        let new = table.clone();
        self.change_table(&part, &id, |table| {
            *table = new.clone();
            Ok(())
        })?;
        Ok(json!({ "slide": self.slide_id(&part), "shape": id, "cells": edits.len() }))
    }

    fn insert_cells(
        &mut self,
        args: &Args<'_>,
        along: &Along,
        most: usize,
    ) -> Result<Value, String> {
        let is_rows = along.span == "rowSpan";
        let (part, id) = self.shape(args)?;
        let values = args.list("values")?;
        let count = args
            .count("count")?
            .or(values.map(Vec::len))
            .unwrap_or(1)
            .max(1);
        if values.is_some_and(|v| v.len() != count) {
            return Err("'values' and 'count' do not match.".into());
        }
        let position = args.count("position")?;
        let mut start = 0;
        let mut size = (0, 0);
        self.change_table(&part, &id, |table| {
            let mut cells = take_cells(table);
            size = (cells.len(), cells.first().map_or(0, Vec::len));
            if !is_rows {
                cells = transpose(cells);
            }
            let have = cells.len();
            if have == 0 || have + count > most {
                return Err(format!("A table can have at most {most} of these."));
            }
            start = match position {
                None => have,
                Some(n) if (1..=have + 1).contains(&n) => n - 1,
                Some(_) => return Err(format!("'position' must be between 1 and {}.", have + 1)),
            };
            insert_lines(&mut cells, start, count, along);
            let holder = if is_rows {
                &mut *table
            } else {
                table
                    .child_mut("tblGrid")
                    .ok_or("The table has no columns.")?
            };
            let name = if is_rows { "tr" } else { "gridCol" };
            let spots: Vec<usize> = (0..holder.children.len())
                .filter(|i| super::element_at(&holder.children[*i]).is_some_and(|e| e.is(name)))
                .collect();
            let source = spots[start.min(have - 1)];
            let mut line = super::element_at(&holder.children[source])
                .cloned()
                .ok_or("The table is incomplete.")?;
            // Row and column marks must stay unique.
            line.remove("extLst");
            let at = spots.get(start).copied().unwrap_or(spots[have - 1] + 1);
            for _ in 0..count {
                holder.children.insert(at, Node::Element(line.clone()));
            }
            if !is_rows {
                // Keep the table's width.
                let grid: Vec<f32> = holder
                    .named("gridCol")
                    .map(|c| super::shapes::emu_attr(c, "w"))
                    .collect();
                let added: f32 = grid[start..start + count].iter().sum();
                let total: f32 = grid.iter().sum();
                let by = (total - added) / total.max(1.0);
                for column in holder.elements_mut().filter(|e| e.is("gridCol")) {
                    let own = super::shapes::emu_attr(column, "w");
                    column.set("w", super::to_emu(own * by));
                }
                cells = transpose(cells);
            }
            put_cells(table, cells);
            Ok(())
        })?;
        if let Some(values) = values {
            let mut shape = self.peek(&part, &id)?;
            let mut cells = take_cells(table_of(&mut shape)?);
            for (i, line) in values.iter().enumerate() {
                let line = line.as_array().ok_or("'values' must be a list of lists.")?;
                for (j, value) in line.iter().enumerate() {
                    let (row, column) = if is_rows {
                        (start + i, j)
                    } else {
                        (j, start + i)
                    };
                    let cell = cells
                        .get_mut(row)
                        .and_then(|r| r.get_mut(column))
                        .ok_or("'values' has more entries than the table has cells.")?;
                    let map = cell_args(value);
                    let own = Args::of(&map, "Each cell")?;
                    self.write_cell(&part, cell, &own)?;
                    own.finish()?;
                }
            }
            put_cells(table_of(&mut shape)?, cells);
            self.change(&part, &id, |old| {
                *old = shape.clone();
                Ok(())
            })?;
        }
        let total = if is_rows { size.0 } else { size.1 } + count;
        Ok(json!({
            "slide": self.slide_id(&part), "shape": id, "position": start + 1, "added": count, "total": total,
        }))
    }

    pub(super) fn insert_table_rows(&mut self, args: &Args<'_>) -> Result<Value, String> {
        self.insert_cells(args, &ROWS, MAX_ROWS)
    }

    pub(super) fn insert_table_columns(&mut self, args: &Args<'_>) -> Result<Value, String> {
        self.insert_cells(args, &COLUMNS, MAX_COLUMNS)
    }

    fn delete_cells(&mut self, args: &Args<'_>, along: &Along) -> Result<Value, String> {
        let is_rows = along.span == "rowSpan";
        let (part, id) = self.shape(args)?;
        let first = args
            .count("position")?
            .filter(|n| *n > 0)
            .ok_or("'position' is required and counts from 1.")?;
        let count = args.count("count")?.unwrap_or(1).max(1);
        let left = self.change_table(&part, &id, |table| {
            let mut cells = take_cells(table);
            if !is_rows {
                cells = transpose(cells);
            }
            let have = cells.len();
            if first - 1 + count > have {
                return Err(format!("The table has only {have} of these."));
            }
            if count == have {
                return Err("That would remove the whole table. Use delete_shape.".into());
            }
            for _ in 0..count {
                delete_line(&mut cells, first - 1, along);
            }
            let name = if is_rows { "tr" } else { "gridCol" };
            let holder = if is_rows {
                &mut *table
            } else {
                table
                    .child_mut("tblGrid")
                    .ok_or("The table has no columns.")?
            };
            let mut seen = 0;
            holder.children.retain(|n| {
                if !super::element_at(n).is_some_and(|e| e.is(name)) {
                    return true;
                }
                seen += 1;
                !(first..first + count).contains(&seen)
            });
            if !is_rows {
                cells = transpose(cells);
            }
            put_cells(table, cells);
            Ok(have - count)
        })?;
        Ok(json!({
            "slide": self.slide_id(&part), "shape": id, "deleted": count, "total": left,
        }))
    }

    pub(super) fn delete_table_rows(&mut self, args: &Args<'_>) -> Result<Value, String> {
        self.delete_cells(args, &ROWS)
    }

    pub(super) fn delete_table_columns(&mut self, args: &Args<'_>) -> Result<Value, String> {
        self.delete_cells(args, &COLUMNS)
    }

    pub(super) fn merge_table_cells(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (part, id) = self.shape(args)?;
        let need = |key: &str| -> Result<usize, String> {
            args.count(key)?
                .filter(|n| *n > 0)
                .ok_or_else(|| format!("'{key}' is required and counts from 1."))
        };
        let (row, column) = (need("row")? - 1, need("column")? - 1);
        let (rows, columns) = (need("rows")?, need("columns")?);
        self.change_table(&part, &id, |table| {
            let mut cells = take_cells(table);
            let (height, width) = (cells.len(), cells.first().map_or(0, Vec::len));
            if row + rows > height || column + columns > width {
                return Err(format!("The table has {height} rows and {width} columns."));
            }
            // Take apart a merged cell that starts here first. A 1 by 1 merge does only that.
            let old = (
                span(&cells[row][column], "rowSpan"),
                span(&cells[row][column], "gridSpan"),
            );
            for line in cells.iter_mut().skip(row).take(old.0) {
                for cell in line.iter_mut().skip(column).take(old.1) {
                    for name in ["rowSpan", "gridSpan", "hMerge", "vMerge"] {
                        cell.unset(name);
                    }
                }
            }
            let mut words = Vec::new();
            for line in cells.iter_mut().skip(row).take(rows) {
                for cell in line.iter_mut().skip(column).take(columns) {
                    let merged = span(cell, "rowSpan") > 1
                        || span(cell, "gridSpan") > 1
                        || cell.flag("hMerge") == Some(true)
                        || cell.flag("vMerge") == Some(true);
                    if merged {
                        return Err(
                            "Part of this area is already merged. Split it first by merging 1 row and 1 column at its first cell."
                                .into(),
                        );
                    }
                    if let Some(body) = cell.child_mut("txBody") {
                        words.extend(
                            body.named("p")
                                .filter(|p| !p.text().trim().is_empty())
                                .cloned(),
                        );
                    }
                }
            }
            for (r, line) in cells.iter_mut().skip(row).take(rows).enumerate() {
                for (c, cell) in line.iter_mut().skip(column).take(columns).enumerate() {
                    if (r, c) == (0, 0) {
                        if rows * columns > 1
                            && !words.is_empty()
                            && let Some(body) = cell.child_mut("txBody")
                        {
                            body.remove("p");
                            for p in words.drain(..) {
                                body.push(p);
                            }
                        }
                        set_span(cell, "rowSpan", rows);
                        set_span(cell, "gridSpan", columns);
                        continue;
                    }
                    // The words moved to the merged cell.
                    let properties = cell.child("tcPr").cloned();
                    *cell = empty_cell();
                    if let Some(own) = properties {
                        cell.remove("tcPr");
                        cell.push(own);
                    }
                    if r > 0 {
                        cell.set("vMerge", "1");
                        set_span(cell, "gridSpan", if c == 0 { columns } else { 1 });
                    }
                    if c > 0 {
                        cell.set("hMerge", "1");
                        set_span(cell, "rowSpan", if r == 0 { rows } else { 1 });
                    }
                }
            }
            put_cells(table, cells);
            Ok(())
        })?;
        Ok(json!({ "slide": self.slide_id(&part), "shape": id, "rows": rows, "columns": columns }))
    }
}
