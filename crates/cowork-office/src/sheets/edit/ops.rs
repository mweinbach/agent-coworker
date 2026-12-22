//! The operations a caller can ask for, as JSON.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer};
use serde_json::Value as Json;

use super::DrawingClip;
use crate::sheets::pivot::change::{Label, Wish};
use crate::sheets::vba::CodeChange;

/// Tells a field that is null from one that is missing.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    #[default]
    All,
    Contents,
    Values,
    Formats,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Size {
    Number(f64),
    Word(String),
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Column {
    Number(u32),
    Letters(String),
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BorderSpec {
    pub all: Option<String>,
    pub outline: Option<String>,
    pub inside: Option<String>,
    pub inside_horizontal: Option<String>,
    pub inside_vertical: Option<String>,
    pub top: Option<String>,
    pub bottom: Option<String>,
    pub left: Option<String>,
    pub right: Option<String>,
}

/// Every part is optional, and what is left out stays as it is.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Look {
    pub number_format: Option<String>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strike: Option<bool>,
    pub font: Option<String>,
    pub size: Option<f64>,
    pub color: Option<String>,
    pub fill: Option<String>,
    pub align: Option<String>,
    pub valign: Option<String>,
    pub wrap: Option<bool>,
    pub shrink: Option<bool>,
    pub indent: Option<u8>,
    pub rotation: Option<i16>,
    pub borders: Option<BorderSpec>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Rule {
    /// Operators: >, >=, <, <=, =, <>, between, not_between.
    Cell {
        operator: String,
        value: Json,
        value2: Option<Json>,
    },
    Formula {
        formula: String,
    },
    Text {
        operator: Option<String>,
        text: String,
    },
    Top {
        count: Option<u32>,
        percent: Option<bool>,
        bottom: Option<bool>,
    },
    Average {
        below: Option<bool>,
    },
    Duplicates {
        unique: Option<bool>,
    },
    Blanks {
        filled: Option<bool>,
    },
    Errors {},
    ColorScale {
        colors: Vec<String>,
    },
    DataBar {
        color: Option<String>,
    },
    Icons {
        set: Option<String>,
        reverse: Option<bool>,
    },
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeriesSpec {
    pub name: Option<String>,
    pub values: String,
    pub color: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Set {
        range: Option<String>,
        sheet: Option<String>,
        #[serde(default, deserialize_with = "present")]
        value: Option<Option<Json>>,
        values: Option<Vec<Vec<Json>>>,
        cells: Option<BTreeMap<String, Json>>,
        #[serde(default)]
        as_typed: bool,
    },
    Clear {
        range: String,
        sheet: Option<String>,
        #[serde(default)]
        what: What,
    },
    Copy {
        from: String,
        to: String,
        sheet: Option<String>,
        #[serde(default)]
        what: What,
    },
    Move {
        from: String,
        to: String,
        sheet: Option<String>,
    },
    Replace {
        find: String,
        replace: String,
        range: Option<String>,
        sheet: Option<String>,
        #[serde(default)]
        whole_cell: bool,
        #[serde(default)]
        match_case: bool,
    },
    Sort {
        range: String,
        sheet: Option<String>,
        by: Vec<SortKey>,
        #[serde(default)]
        header: bool,
    },
    InsertRows {
        sheet: Option<String>,
        at: u32,
        count: Option<u32>,
    },
    DeleteRows {
        sheet: Option<String>,
        at: u32,
        count: Option<u32>,
    },
    InsertColumns {
        sheet: Option<String>,
        at: Column,
        count: Option<u32>,
    },
    DeleteColumns {
        sheet: Option<String>,
        at: Column,
        count: Option<u32>,
    },
    AddSheet {
        name: String,
        position: Option<usize>,
    },
    RenameSheet {
        sheet: String,
        name: String,
    },
    DeleteSheet {
        sheet: String,
    },
    MoveSheet {
        sheet: String,
        position: usize,
    },
    SheetView {
        sheet: Option<String>,
        hidden: Option<bool>,
        tab_color: Option<String>,
        gridlines: Option<bool>,
        active: Option<bool>,
    },
    Format {
        range: String,
        sheet: Option<String>,
        look: Look,
    },
    Merge {
        range: String,
        sheet: Option<String>,
        #[serde(default)]
        across: bool,
    },
    Unmerge {
        range: String,
        sheet: Option<String>,
    },
    Columns {
        columns: String,
        sheet: Option<String>,
        width: Option<Size>,
        hidden: Option<bool>,
    },
    Rows {
        rows: String,
        sheet: Option<String>,
        height: Option<Size>,
        hidden: Option<bool>,
    },
    Freeze {
        sheet: Option<String>,
        #[serde(default)]
        rows: u32,
        #[serde(default)]
        columns: u32,
    },
    AutoFilter {
        range: Option<String>,
        sheet: Option<String>,
        #[serde(default)]
        remove: bool,
    },
    AddTable {
        range: String,
        sheet: Option<String>,
        name: Option<String>,
        style: Option<String>,
    },
    ResizeTable {
        name: String,
        range: String,
    },
    ConditionalFormat {
        range: String,
        sheet: Option<String>,
        rule: Rule,
        format: Option<Look>,
    },
    ClearConditionalFormats {
        range: String,
        sheet: Option<String>,
    },
    Validation {
        range: String,
        sheet: Option<String>,
        #[serde(rename = "type")]
        kind: String,
        list: Option<Json>,
        operator: Option<String>,
        value: Option<Json>,
        value2: Option<Json>,
        message: Option<String>,
        #[serde(default)]
        allow_other: bool,
    },
    ClearValidation {
        range: String,
        sheet: Option<String>,
    },
    AddChart {
        sheet: Option<String>,
        #[serde(rename = "type")]
        kind: String,
        range: Option<String>,
        series: Option<Vec<SeriesSpec>>,
        categories: Option<String>,
        title: Option<String>,
        x_title: Option<String>,
        y_title: Option<String>,
        at: Option<String>,
        width: Option<f64>,
        height: Option<f64>,
        legend: Option<String>,
        #[serde(default)]
        stacked: bool,
        #[serde(default)]
        labels: bool,
        number_format: Option<String>,
    },
    ChangeChart {
        sheet: Option<String>,
        name: String,
        nth: Option<usize>,
        #[serde(rename = "type")]
        kind: Option<String>,
        #[serde(default, deserialize_with = "present")]
        title: Option<Option<String>>,
        range: Option<String>,
        series: Option<Vec<SeriesSpec>>,
        categories: Option<String>,
        legend: Option<String>,
        #[serde(default, deserialize_with = "present")]
        x_title: Option<Option<String>>,
        #[serde(default, deserialize_with = "present")]
        y_title: Option<Option<String>>,
        labels: Option<bool>,
        colors: Option<Vec<Option<String>>>,
        #[serde(default, deserialize_with = "present")]
        number_format: Option<Option<String>>,
    },
    PlaceDrawing {
        sheet: Option<String>,
        name: String,
        nth: Option<usize>,
        at: Option<String>,
        dx: Option<f64>,
        dy: Option<f64>,
        width: Option<f64>,
        height: Option<f64>,
    },
    /// Another copy in the same workbook.
    CopyDrawing {
        sheet: Option<String>,
        name: String,
        nth: Option<usize>,
        to: Option<String>,
        dx: Option<f64>,
        dy: Option<f64>,
        /// The workbook it comes from. Whoever has the files turns this into `paste_drawing`.
        from_file: Option<String>,
    },
    /// Puts down what was taken out of a workbook, which can be another one.
    PasteDrawing {
        sheet: Option<String>,
        at: String,
        dx: Option<f64>,
        dy: Option<f64>,
        clip: Box<DrawingClip>,
    },
    /// Changes the code of the macros. Only what asks the person first may use it.
    ChangeMacros {
        changes: Vec<CodeChange>,
        /// Opens a project that is protected.
        password: Option<String>,
    },
    AddPicture {
        sheet: Option<String>,
        at: String,
        dx: Option<f64>,
        dy: Option<f64>,
        width: Option<f64>,
        height: Option<f64>,
        name: Option<String>,
        alt_text: Option<String>,
        /// The picture as base64.
        data: Option<String>,
        /// Whoever has the files reads this one and gives its `data`.
        path: Option<String>,
    },
    DeleteDrawing {
        sheet: Option<String>,
        name: String,
        nth: Option<usize>,
    },
    /// Makes a pivot table from cells, a table, or a name.
    CreatePivot {
        source: String,
        /// The first cell, on a sheet that is there.
        at: Option<String>,
        /// The name of a new sheet for it.
        sheet: Option<String>,
        name: Option<String>,
        #[serde(default)]
        overwrite: bool,
        #[serde(default)]
        wish: Box<Wish>,
    },
    ChangePivot {
        name: String,
        sheet: Option<String>,
        new_name: Option<String>,
        source: Option<String>,
        #[serde(default)]
        overwrite: bool,
        #[serde(default)]
        wish: Box<Wish>,
    },
    RefreshPivot {
        name: Option<String>,
        sheet: Option<String>,
        #[serde(default)]
        overwrite: bool,
        /// The name of a chosen file with new rows for data that is outside the workbook.
        from_file: Option<String>,
        /// Where the rows are in that file.
        source: Option<String>,
        /// The file as base64. Whoever has the files reads it.
        data: Option<String>,
    },
    DeletePivot {
        name: String,
        sheet: Option<String>,
    },
    /// Puts buttons or a timeline on a sheet that filter a pivot table or a table.
    AddSlicer {
        pivot: Option<String>,
        table: Option<String>,
        field: String,
        #[serde(default)]
        timeline: bool,
        /// The sheet of the pivot table.
        sheet: Option<String>,
        at: Option<String>,
        caption: Option<String>,
        columns: Option<u32>,
        style: Option<String>,
        width: Option<f64>,
        height: Option<f64>,
    },
    ChangeSlicer {
        slicer: String,
        caption: Option<String>,
        show_caption: Option<bool>,
        columns: Option<u32>,
        row_height: Option<f64>,
        style: Option<String>,
        level: Option<String>,
        /// All pivot tables that it filters.
        pivots: Option<Vec<String>>,
    },
    /// Chooses what a slicer or timeline lets through.
    Slice {
        slicer: String,
        select: Option<Vec<Label>>,
        from: Option<Label>,
        to: Option<Label>,
        #[serde(default)]
        clear: bool,
        #[serde(default)]
        overwrite: bool,
    },
    DefineName {
        name: String,
        refers_to: String,
    },
    DeleteName {
        name: String,
    },
    Link {
        range: String,
        sheet: Option<String>,
        #[serde(default, deserialize_with = "present")]
        address: Option<Option<String>>,
        text: Option<String>,
    },
    PageSetup {
        sheet: Option<String>,
        orientation: Option<String>,
        paper: Option<String>,
        fit_width: Option<u32>,
        fit_height: Option<u32>,
        scale: Option<u32>,
        print_area: Option<String>,
        repeat_rows: Option<String>,
        repeat_columns: Option<String>,
        gridlines: Option<bool>,
        center: Option<bool>,
        header: Option<String>,
        footer: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SortKey {
    pub column: Column,
    #[serde(default)]
    pub descending: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EditOp {
    pub name: String,
    pub action: Action,
}

impl EditOp {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// How many rows a list of `rows` has once the operation added or removed some.
    pub fn rows_after(&self, rows: usize) -> usize {
        match self.action {
            Action::InsertRows { at, count, .. } if at as usize <= rows => {
                rows + count.unwrap_or(1) as usize
            }
            Action::DeleteRows { at, count, .. } => {
                let left = (rows + 1).saturating_sub(at as usize);
                rows - left.min(count.unwrap_or(1) as usize)
            }
            _ => rows,
        }
    }
}

/// How each operation is written: its name, an example, and what else it takes. Tools and error
/// messages show these to the model.
pub const USAGE: &[(&str, &str, &str)] = &[
    (
        "set",
        r#"{"op":"set","range":"Budget!B2:C3","values":[["Rent",1200],["Total","=SUM(C2:C2)"]]}"#,
        r#""values" has one list for each row and may start from a single cell such as "Budget!B2". Use "value" to put one value in every cell of the range; formulas then adjust as when filling down. Or use "sheet" with "cells", such as {"B2": 5, "D9": "=B2*2"}. Text that starts with = is a formula, a date such as "2026-01-31" becomes a date except in a cell with the format "@" (text), ' in front keeps text as text, and null empties a cell."#,
    ),
    (
        "clear",
        r#"{"op":"clear","range":"Budget!B2:C9","what":"values"}"#,
        r#""what": all, contents (default), values (keeps formulas), or formats."#,
    ),
    (
        "copy",
        r#"{"op":"copy","from":"Budget!C2:C2","to":"Budget!C3:C20","what":"all"}"#,
        r#"Fills the target and adjusts formulas. "what" as in clear."#,
    ),
    (
        "move",
        r#"{"op":"move","from":"Budget!C2:C20","to":"Budget!E2"}"#,
        r#"Cuts and pastes, also to another sheet. Formulas, names, charts, notes, and rules follow the cells, and what was in the new place is replaced."#,
    ),
    (
        "replace",
        r#"{"op":"replace","find":"2025","replace":"2026","range":"Budget!A1:F40"}"#,
        r#"Optional: "whole_cell", "match_case". Without a range or sheet it covers the workbook. Dates, times, and percentages match as they are typed, such as 2026-01-31 or 25%. The answer names cells that were skipped because the new text is no longer such a value."#,
    ),
    (
        "sort",
        r#"{"op":"sort","range":"Budget!A1:F40","by":[{"column":"C","descending":true}],"header":true}"#,
        "Notes, comments, and links move with their row.",
    ),
    (
        "insert_rows",
        r#"{"op":"insert_rows","sheet":"Budget","at":5,"count":2}"#,
        r#"New rows go before row 5. Formulas, charts, and names follow."#,
    ),
    (
        "delete_rows",
        r#"{"op":"delete_rows","sheet":"Budget","at":5,"count":2}"#,
        "",
    ),
    (
        "insert_columns",
        r#"{"op":"insert_columns","sheet":"Budget","at":"C","count":1}"#,
        "",
    ),
    (
        "delete_columns",
        r#"{"op":"delete_columns","sheet":"Budget","at":"C","count":1}"#,
        "",
    ),
    (
        "add_sheet",
        r#"{"op":"add_sheet","name":"Summary","position":1}"#,
        "",
    ),
    (
        "rename_sheet",
        r#"{"op":"rename_sheet","sheet":"Summary","name":"Overview"}"#,
        "",
    ),
    (
        "delete_sheet",
        r#"{"op":"delete_sheet","sheet":"Overview"}"#,
        "",
    ),
    (
        "move_sheet",
        r#"{"op":"move_sheet","sheet":"Budget","position":1}"#,
        "",
    ),
    (
        "sheet_view",
        r##"{"op":"sheet_view","sheet":"Budget","gridlines":false,"tab_color":"#1F3864","active":true,"hidden":false}"##,
        "",
    ),
    (
        "format",
        r##"{"op":"format","range":"Budget!A1:F1","bold":true,"fill":"#1F3864","color":"#FFFFFF","align":"center"}"##,
        r#"Also: number_format, italic, underline, strike, font, size, valign (top, center, bottom), wrap, shrink, indent, rotation, and borders such as {"bottom": "thin #808080"} with all, outline, inside, inside_horizontal, inside_vertical, top, bottom, left, or right."#,
    ),
    (
        "merge",
        r#"{"op":"merge","range":"Budget!H1:K1","across":false}"#,
        "",
    ),
    ("unmerge", r#"{"op":"unmerge","range":"Budget!H1:K1"}"#, ""),
    (
        "columns",
        r#"{"op":"columns","columns":"Budget!A:C","width":"auto"}"#,
        r#""width" in characters, "auto", or "default". Optional: "hidden"."#,
    ),
    (
        "rows",
        r#"{"op":"rows","rows":"Budget!1:1","height":24}"#,
        r#""height" in points or "auto". Optional: "hidden"."#,
    ),
    (
        "freeze",
        r#"{"op":"freeze","sheet":"Budget","rows":1,"columns":0}"#,
        "",
    ),
    (
        "auto_filter",
        r#"{"op":"auto_filter","range":"Budget!A1:F40"}"#,
        r#""remove": true with a sheet takes it away."#,
    ),
    (
        "add_table",
        r#"{"op":"add_table","range":"Budget!A1:F40","name":"Costs","style":"TableStyleMedium2"}"#,
        r#"The first row is the header."#,
    ),
    (
        "resize_table",
        r#"{"op":"resize_table","name":"Costs","range":"Budget!A1:F60"}"#,
        "",
    ),
    (
        "conditional_format",
        r##"{"op":"conditional_format","range":"Budget!D2:D40","rule":{"type":"cell","operator":"<","value":0},"format":{"color":"#9C0006","fill":"#FFC7CE"}}"##,
        r#"Rule types: cell (operator >, >=, <, <=, =, <>, between, not_between; value, value2), formula (formula), text (operator, text), top (count, percent, bottom), average (below), duplicates (unique), blanks (filled), errors, and without a format: color_scale (colors), data_bar (color), icons (set such as "3Arrows", reverse)."#,
    ),
    (
        "clear_conditional_formats",
        r#"{"op":"clear_conditional_formats","range":"Budget!A1:F40"}"#,
        "",
    ),
    (
        "validation",
        r#"{"op":"validation","range":"Budget!E2:E40","type":"list","list":["Open","Paid"],"message":"Choose a status."}"#,
        r#"Types: list (a list of choices or a range), whole, decimal, date, time, text_length (operator, value, value2), custom (value is a formula)."#,
    ),
    (
        "clear_validation",
        r#"{"op":"clear_validation","range":"Budget!E2:E40"}"#,
        "",
    ),
    (
        "add_chart",
        r#"{"op":"add_chart","sheet":"Budget","type":"column","title":"Costs by month","categories":"Budget!A2:A13","series":[{"name":"Budget!B1","values":"Budget!B2:B13"}],"at":"H2","width":480,"height":280}"#,
        r#"Types: column, bar, line, area, pie, doughnut, scatter. Instead of "series" and "categories", "range" can name a block such as "Budget!A1:C13" with labels in its first column and names in its first row, or parts of it such as "Budget!A1:A13,C1:C13". Optional: x_title, y_title, legend (top, bottom, left, right, none), stacked, labels, number_format, and a "color" for a series. Sizes are in points."#,
    ),
    (
        "change_chart",
        r#"{"op":"change_chart","sheet":"Budget","name":"Chart 1","type":"line","title":"Costs so far","range":"Budget!A1:B13"}"#,
        r##"Give only what changes: "type", "title", "x_title", and "y_title" (null removes one), "legend", "labels" (true or false), "number_format", and the data as in add_chart. "colors" has one color for each series, or for each slice of a round chart, such as ["#1F4E78", null]; null keeps one. Everything else stays where the new type has it."##,
    ),
    (
        "place_drawing",
        r#"{"op":"place_drawing","sheet":"Budget","name":"Chart 1","at":"H4","width":520,"height":300}"#,
        r#"Moves or resizes a chart, picture, or shape. "dx" and "dy" are points from the corner of the cell "at". Without "at" it stays where it is. When several have the same name, "nth" (1, 2, ...) says which one, also in change_chart and delete_drawing."#,
    ),
    (
        "copy_drawing",
        r#"{"op":"copy_drawing","sheet":"Budget","name":"Chart 1","to":"Notes!B2"}"#,
        r#"Puts another copy of a chart, picture, or shape on a sheet. A chart keeps showing the same cells. Without "to" it goes next to the original. "from_file" names another workbook to copy from; a chart then keeps its values and is linked to that file."#,
    ),
    (
        "add_picture",
        r#"{"op":"add_picture","sheet":"Budget","path":"logo.png","at":"H2","width":120,"alt_text":"Company logo"}"#,
        r#"PNG, JPEG, GIF, BMP, TIFF, WebP, EMF, or WMF. Sizes are in points; with only one of "width" and "height" the other follows. Optional: "name", "dx", "dy"."#,
    ),
    (
        "delete_drawing",
        r#"{"op":"delete_drawing","sheet":"Budget","name":"Chart 1"}"#,
        r#"Removes a chart, picture, or shape."#,
    ),
    (
        "create_pivot",
        r##"{"op":"create_pivot","source":"Data!A1:F200","sheet":"Summary","rows":["Region","Product"],"columns":["Quarter"],"values":[{"field":"Sales","function":"sum","number_format":"#,##0"}]}"##,
        r#"The first row of "source" has the field names; it can also be the name of a table. "sheet" is the name of a new sheet; use "at" such as "Data!H3" for a place on a sheet that is there. Optional: "name", "filters", and everything of change_pivot. "overwrite": true replaces cells that are in the way."#,
    ),
    (
        "change_pivot",
        r#"{"op":"change_pivot","name":"PivotTable1","rows":["Region"],"values":["Sales",{"field":"Sales","name":"Share","show_as":"percent_of_total"}],"fields":{"Region":{"sort":"descending","sort_by":"Sum of Sales","hide":["North"]}}}"#,
        r#"Give only what changes. "rows", "columns", "filters", and "values" are complete lists, and a field that is not in them is taken out only from the lists given. Functions: sum, count, average, max, min, product, count_numbers, std_dev, std_dev_p, var, var_p. "show_as": normal, percent_of_total, percent_of_row, percent_of_column, percent_of, difference, percent_difference, running_total, rank_ascending, rank_descending, index, and others, with "base_field" and "base_item" where one is needed. "fields" has settings by field: sort (ascending, descending, manual), sort_by, sort_in: {"Product": "Lamp"} to sort by the values of one column or row, show or hide (items), order, collapsed, subtotals, caption, show_empty, filter, calculated items such as {"Coast": "=North+South"} (null removes one), and group: {"by": ["years","months"], "start": "2024-01-01", "end": "2025-01-01"} for dates, where the end is the first day that is left out, {"by": 7} for groups of days, {"by": 10, "start": 0, "end": 100} for numbers, {"groups": {"West": ["CA","OR"]}} for others, or null. A filter is {"by": "label", "is": "begins_with", "value": "A"}, {"by": "date", "is": "between", "value": "2024-01-01", "and": "2024-03-31"} or a period such as this_month, last_quarter, year_to_date, q1, january, {"by": "value", "of": "Sum of Sales", "is": ">=", "value": 40}, {"by": "top", "of": "Sum of Sales", "count": 10} with "bottom", "percent", or "sum" as other choices, or null. Also: "source", "new_name", "calculated": {"Margin": "=Sales-Costs"} (null removes one), "layout" (compact, outline, tabular), "total_row", "total_column", "subtotals" (top, bottom, none), "repeat_labels", "merge_labels", "blank_lines", "style", "row_stripes", "column_stripes"."#,
    ),
    (
        "refresh_pivot",
        r#"{"op":"refresh_pivot","name":"PivotTable1"}"#,
        r#"Reads the data again. Without a name, all pivot tables are refreshed, or those of "sheet". A pivot table on another workbook, a database, or another connection takes new rows from a workbook or CSV file with "from_file": "sales.xlsx", and "source" such as "Data!A1:F200" when the file has several sheets. The columns need the same headings. Without that, its layout, filters, and sorting still work, with the copy of the data in the file."#,
    ),
    (
        "add_slicer",
        r#"{"op":"add_slicer","pivot":"PivotTable1","field":"Region","caption":"Sales region","columns":2}"#,
        r#"Buttons that filter a pivot table by one of its fields, also one that is nowhere in it. "timeline": true makes a timeline for a field with dates instead. With "table" instead of "pivot" it filters the rows of a table by a column. Without "at" it goes beside what it filters. Optional: "sheet", "width" and "height" in points, "style" (SlicerStyleLight1 to 6, SlicerStyleDark1 to 6). Move and delete it with place_drawing and delete_drawing."#,
    ),
    (
        "slice",
        r#"{"op":"slice","slicer":"Region","select":["North"]}"#,
        r#"Chooses the items that a slicer lets through. A timeline takes "from" and "to", such as "2024-01-01" and "2024-03-31". "clear": true shows everything again."#,
    ),
    (
        "change_slicer",
        r#"{"op":"change_slicer","slicer":"Region","caption":"Region","columns":1,"pivots":["PivotTable1"]}"#,
        r#"Give only what changes: "caption", "show_caption", "columns", "row_height", "style", and "level" of a timeline (years, quarters, months, days). "pivots" is the complete list of pivot tables that it filters, which have to share their data."#,
    ),
    (
        "delete_pivot",
        r#"{"op":"delete_pivot","name":"PivotTable1"}"#,
        "",
    ),
    (
        "define_name",
        r#"{"op":"define_name","name":"TaxRate","refers_to":"=Budget!$B$1"}"#,
        "",
    ),
    (
        "delete_name",
        r#"{"op":"delete_name","name":"TaxRate"}"#,
        "",
    ),
    (
        "link",
        r#"{"op":"link","range":"Budget!A5","address":"https://example.com","text":"Source"}"#,
        r##"An address such as "#Notes!A1" leads to a cell. null removes the link."##,
    ),
    (
        "page_setup",
        r#"{"op":"page_setup","sheet":"Budget","orientation":"landscape","fit_width":1,"fit_height":0,"repeat_rows":"1:1"}"#,
        r#"Optional: paper (letter, a4, ...), scale, print_area, repeat_columns, gridlines, center, header, footer. 0 pages means as many as needed."#,
    ),
];

/// What the app writes after a copy. Nobody writes such a clip by hand, so the list above is without
/// it.
const PASTE: (&str, &str, &str) = (
    "paste_drawing",
    r#"{"op":"paste_drawing","at":"Budget!B2","clip":{}}"#,
    "",
);

/// Changes code, which runs later. It has a tool of its own that asks the person, so the list above
/// is without it too.
pub const CHANGE_MACROS: &str = "change_macros";
const MACROS: (&str, &str, &str) = (
    CHANGE_MACROS,
    r#"{"op":"change_macros","changes":[{"action":"set","module":"Module1","code":"Sub Hello()\nEnd Sub"}]}"#,
    "",
);

fn parse_op(json: &Json) -> Result<EditOp, String> {
    let object = json
        .as_object()
        .ok_or("An operation has to be an object with an \"op\".")?;
    let name = object
        .get("op")
        .and_then(Json::as_str)
        .ok_or("\"op\" is missing. It names the operation, such as \"set\".")?;
    let known = USAGE.iter().chain([&PASTE, &MACROS]).find(|u| u.0 == name);
    let Some((_, example, more)) = known else {
        let names: Vec<&str> = USAGE.iter().map(|u| u.0).collect();
        return Err(format!(
            "There is no operation \"{name}\". Use one of: {}.",
            names.join(", ")
        ));
    };
    let mut object = object.clone();
    // Looks and pivot settings stand next to the rest, which is easier to write.
    let inner: Option<(&str, &[&str])> = match name {
        "format" => Some(("look", &["op", "range", "sheet"])),
        "create_pivot" => Some((
            "wish",
            &["op", "source", "at", "sheet", "name", "overwrite"],
        )),
        "change_pivot" => Some((
            "wish",
            &["op", "name", "sheet", "new_name", "source", "overwrite"],
        )),
        _ => None,
    };
    if let Some((inner, outer)) = inner {
        let mut own = serde_json::Map::new();
        object.retain(|key, value| {
            let stays = outer.contains(&key.as_str());
            if !stays {
                own.insert(key.clone(), value.take());
            }
            stays
        });
        if own.is_empty() && name == "format" {
            return Err("Say what to change, such as \"bold\": true.".into());
        }
        object.insert(inner.into(), Json::Object(own));
    }
    let action = serde_json::from_value(Json::Object(object))
        .map_err(|e| format!("{e}. It is written like this: {example} {more}"))?;
    Ok(EditOp {
        name: name.to_owned(),
        action,
    })
}

/// Reads a list of operations.
pub fn parse_ops(json: &Json) -> Result<Vec<EditOp>, String> {
    let list = json.as_array().ok_or("\"operations\" has to be a list.")?;
    list.iter()
        .enumerate()
        .map(|(i, op)| {
            parse_op(op).map_err(|e| {
                let name = op.get("op").and_then(Json::as_str).unwrap_or("?");
                format!("Operation {} ({name}): {e} Nothing was changed.", i + 1)
            })
        })
        .collect()
}
