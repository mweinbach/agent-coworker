//! The operations a caller can ask for, as JSON.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer};
use serde_json::Value as Json;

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
        series: Vec<SeriesSpec>,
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
    DeleteDrawing {
        sheet: Option<String>,
        name: String,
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
}

const NAMES: &[&str] = &[
    "set",
    "clear",
    "copy",
    "replace",
    "sort",
    "insert_rows",
    "delete_rows",
    "insert_columns",
    "delete_columns",
    "add_sheet",
    "rename_sheet",
    "delete_sheet",
    "move_sheet",
    "sheet_view",
    "format",
    "merge",
    "unmerge",
    "columns",
    "rows",
    "freeze",
    "auto_filter",
    "add_table",
    "resize_table",
    "conditional_format",
    "clear_conditional_formats",
    "validation",
    "clear_validation",
    "add_chart",
    "delete_drawing",
    "define_name",
    "delete_name",
    "link",
    "page_setup",
];

fn parse_op(json: &Json) -> Result<EditOp, String> {
    let object = json
        .as_object()
        .ok_or("An operation has to be an object with an \"op\".")?;
    let name = object
        .get("op")
        .and_then(Json::as_str)
        .ok_or("\"op\" is missing. It names the operation, such as \"set\".")?;
    if !NAMES.contains(&name) {
        return Err(format!(
            "There is no operation \"{name}\". Use one of: {}.",
            NAMES.join(", ")
        ));
    }
    let mut object = object.clone();
    if name == "format" {
        // The looks stand next to the range, which is easier to write.
        let mut look = serde_json::Map::new();
        object.retain(|key, value| {
            let stays = matches!(key.as_str(), "op" | "range" | "sheet");
            if !stays {
                look.insert(key.clone(), value.take());
            }
            stays
        });
        if look.is_empty() {
            return Err("Say what to change, such as \"bold\": true.".into());
        }
        object.insert("look".into(), Json::Object(look));
    }
    let action = serde_json::from_value(Json::Object(object)).map_err(|e| format!("{e}."))?;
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
