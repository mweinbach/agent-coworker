//! Which cells an operation gives new contents, for the events that tell macros about them.

use serde_json::Value as Json;

use crate::sheets::edit::split_range;
use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS};

/// Cells of a sheet. Without a name it is the one that is shown.
pub type Place = (Option<String>, Area);

fn place(op: &Json, key: &str) -> Option<Place> {
    let (sheet, area) = split_range(op[key].as_str()?).ok()?;
    let sheet = sheet.or_else(|| op["sheet"].as_str().map(str::to_owned));
    Some((sheet, Area::parse(area)?))
}

/// An area that starts at the first cell of another one.
fn sized(area: Area, rows: u32, cols: u32) -> Area {
    Area {
        bottom: area.top.saturating_add(rows.max(1) - 1).min(MAX_ROWS - 1),
        right: area.left.saturating_add(cols.max(1) - 1).min(MAX_COLS - 1),
        ..area
    }
}

/// How far a copy goes: over the whole target when it fits into that evenly.
fn copied(from: Area, to: Area) -> Area {
    let size = |to: u32, from: u32| if to.is_multiple_of(from) { to } else { from };
    sized(
        to,
        size(to.rows(), from.rows()),
        size(to.cols(), from.cols()),
    )
}

/// The number of a column that is given as a number or in letters, counted from 1.
fn column(value: &Json) -> Option<u32> {
    match value {
        Json::String(letters) => Area::parse(&format!("{letters}1")).map(|a| a.left + 1),
        value => value.as_u64().and_then(|v| u32::try_from(v).ok()),
    }
}

/// The cells whose contents an operation changes. Looks, sizes, and drawings are not contents.
pub fn changed_cells(op: &Json) -> Vec<Place> {
    let sheet = || op["sheet"].as_str().map(str::to_owned);
    let is_look = op["what"] == "formats";
    let found = match op["op"].as_str().unwrap_or_default() {
        "set" => {
            if let Some(cells) = op["cells"].as_object() {
                let cell = |name: &String| {
                    let (own, area) = split_range(name).ok()?;
                    Some((own.or_else(sheet), Area::parse(area)?))
                };
                return cells.keys().filter_map(cell).collect();
            }
            place(op, "range").map(|(sheet, area)| match op["values"].as_array() {
                Some(rows) => {
                    let cols = rows.iter().filter_map(Json::as_array).map(Vec::len).max();
                    let area = sized(area, rows.len() as u32, cols.unwrap_or(1) as u32);
                    (sheet, area)
                }
                None => (sheet, area),
            })
        }
        "clear" if !is_look => place(op, "range"),
        "sort" | "replace" | "remove_duplicates" | "subtotal" => place(op, "range"),
        "copy" if !is_look => (place(op, "from").zip(place(op, "to")))
            .map(|((_, from), (sheet, to))| (sheet, copied(from, to))),
        "move" => {
            let moved = place(op, "from").zip(place(op, "to"));
            return moved.map_or_else(Vec::new, |((old, from), (new, to))| {
                let to = sized(to, from.rows(), from.cols());
                vec![(old, from), (new, to)]
            });
        }
        name @ ("insert_rows" | "delete_rows" | "insert_columns" | "delete_columns") => {
            let is_rows = name.ends_with("rows");
            let at = if is_rows {
                op["at"].as_u64().and_then(|v| u32::try_from(v).ok())
            } else {
                column(&op["at"])
            };
            let count = op["count"].as_u64().unwrap_or(1).clamp(1, MAX_ROWS.into()) as u32;
            at.and_then(|at| at.checked_sub(1)).map(|at| {
                let area = if is_rows {
                    sized(Area::cell(at, 0), count, MAX_COLS)
                } else {
                    sized(Area::cell(0, at), MAX_ROWS, count)
                };
                (sheet(), area)
            })
        }
        _ => None,
    };
    found.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn operations_name_the_cells_they_change() {
        let cases = [
            (
                json!({"op": "set", "range": "Data!B2", "values": [[1, 2], [3]]}),
                "Data B2:C3",
            ),
            (
                json!({"op": "set", "sheet": "S", "cells": {"A1": 1, "Data!C3": 2}}),
                "S A1 Data C3",
            ),
            (
                json!({"op": "copy", "from": "A1:B2", "to": "D1:G4"}),
                "? D1:G4",
            ),
            (
                json!({"op": "copy", "from": "A1:B2", "to": "D1", "what": "values"}),
                "? D1:E2",
            ),
            (
                json!({"op": "copy", "from": "A1:B2", "to": "D1", "what": "formats"}),
                "",
            ),
            (
                json!({"op": "move", "from": "S!A1:A2", "to": "T!C1"}),
                "S A1:A2 T C1:C2",
            ),
            (
                json!({"op": "delete_rows", "sheet": "S", "at": 3, "count": 2}),
                "S 3:4",
            ),
            (
                json!({"op": "insert_columns", "sheet": "S", "at": "C"}),
                "S C:C",
            ),
            (json!({"op": "insert_rows", "at": 0}), ""),
            (json!({"op": "format", "range": "A1", "bold": true}), ""),
        ];
        for (op, expected) in cases {
            let shown: Vec<String> = changed_cells(&op)
                .into_iter()
                .map(|(sheet, area)| format!("{} {area}", sheet.as_deref().unwrap_or("?")))
                .collect();
            assert_eq!(shown.join(" "), expected, "{op}");
        }
    }
}
