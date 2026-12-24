//! The workbooks, charts and slicers that both sides draw.

use std::sync::Arc;

use data_encoding::BASE64;
use serde_json::{Value as Json, json};

use super::describe::BUNDLED_FAMILY;
use crate::render::{RasterPage, encode_png};
use crate::sheets::charts::{Axis, Chart, LegendPlace, Plot, PlotKind, Series, Stacking};
use crate::sheets::model::{
    Area, Borders, CellFill, ColumnSpan, CondKind, CondRule, CondValue, Edge, ErrorKind, FileKind,
    Font, HAlign, LineStyle, RichRun, Sheet, Style, StyleChange, Table, Theme, VAlign, Value,
    Workbook,
};
use crate::sheets::pivot::{
    Axis as PivotAxis, Cache, Captions, Line, LineKind, Page, Pivot, PivotStyle, Source,
};
use crate::sheets::slicers::{Buttons, Choice, Face, Level, Slicer, Timeline};

pub struct Case {
    pub name: &'static str,
    pub ops: Json,
    /// The area whose looks, places and HTML are compared.
    pub facts: Option<&'static str>,
    /// The part that is drawn as on a screen. Empty for all of it.
    pub range: Option<&'static str>,
    /// How many printed pages are drawn.
    pub pages: Option<usize>,
    pub pixels: bool,
}

fn case(name: &'static str, area: &'static str, ops: Json) -> Case {
    Case {
        name,
        ops,
        facts: (!area.is_empty()).then_some(area),
        range: Some(area),
        pages: None,
        pixels: false,
    }
}

impl Case {
    fn with_pixels(self) -> Self {
        Self {
            pixels: true,
            ..self
        }
    }

    fn printed(self, pages: usize) -> Self {
        Self {
            pages: Some(pages),
            range: None,
            ..self
        }
    }
}

fn picture() -> String {
    let rgba: Vec<u8> = (0..32u8)
        .flat_map(|i| [i * 8, 20, 255 - i * 8, 255])
        .collect();
    let page = RasterPage {
        width: 8,
        height: 4,
        rgba,
    };
    BASE64.encode(&encode_png(&page).unwrap())
}

fn block(rows: u32, cols: u32) -> Json {
    let row = |r| {
        (1..=cols)
            .map(|c| json!(format!("r{r}c{c}")))
            .collect::<Vec<_>>()
    };
    (1..=rows).map(row).collect::<Vec<_>>().into()
}

fn sales() -> Json {
    json!([
        ["Region", "Item", "Count", "Price", "Share"],
        ["North", "Tea", 12, 3.5, 0.25],
        ["South", "Coffee", 7, 14.25, 0.5],
        ["North", "Milk", -3, 0.99, -0.125],
        ["East", "Tea", 40, 120, 1],
        ["West", null, 0, 3.5, 0.0625],
        ["North", "Bread", 12, 2.75, 0.75]
    ])
}

fn charts_of(kinds: &[(&str, Json)]) -> Json {
    let mut ops = vec![
        json!({"op": "set", "range": "Data!A1", "values": [["Kind", "Sales", "Costs"], ["Tea", 4, 2.5], ["Milk", 9, 3], ["Bread and butter", -2, 6], ["Coffee", 7.5, 1]]}),
    ];
    for (i, (kind, more)) in kinds.iter().enumerate() {
        let at = format!("{}{}", ["A", "F"][i % 2], 7 + i / 2 * 13);
        let mut op = json!({"op": "add_chart", "sheet": "Data", "type": kind, "title": format!("A {kind} chart"), "range": "Data!A1:C5", "at": at, "width": 230, "height": 170});
        for (k, v) in more.as_object().unwrap() {
            op[k] = v.clone();
        }
        ops.push(op);
    }
    Json::Array(ops)
}

pub fn drawn() -> Vec<Case> {
    let mut all = vec![
        case("nothing", "", json!([{"op": "sheet_view", "sheet": "Data", "gridlines": true}])),
        case("fonts and colors", "A1:D8", json!([
            {"op": "set", "range": "Data!A1", "values": [["Plain", "Bold", "Italic", "Both"], ["Line", "Struck", "Small", "Large"], ["x2", "x2", "Red", "Filled"], [1, -2.5, true, "=1/0"]]},
            {"op": "format", "range": "Data!B1", "bold": true}, {"op": "format", "range": "Data!C1", "italic": true},
            {"op": "format", "range": "Data!D1", "bold": true, "italic": true, "underline": true}, {"op": "format", "range": "Data!A2", "underline": true},
            {"op": "format", "range": "Data!B2", "strike": true}, {"op": "format", "range": "Data!C2", "size": 6}, {"op": "format", "range": "Data!D2", "size": 24},
            {"op": "format", "range": "Data!A3", "script": "super"}, {"op": "format", "range": "Data!B3", "script": "sub"},
            {"op": "format", "range": "Data!C3", "color": "#FF0000"}, {"op": "format", "range": "Data!D3", "fill": "#1F3864", "color": "#FFFFFF"},
            {"op": "format", "range": "Data!A5:D6", "fill": "#FFEEAA"},
        ])).with_pixels(),
        case("number formats", "A1:C14", json!([
            {"op": "set", "range": "Data!A1", "values": [[1234.5, 0.256, 45000.75], [-1234.5, 0, 1e21], [1.5, "text", 0.000012345], [12345678901.0, 1e-9, 123456789012345.0], [-5, 5, 0], ["2026-01-31", 0.75, 40000]]},
            {"op": "format", "range": "Data!A1:A2", "number_format": "#,##0.00;[Red]-#,##0.00"}, {"op": "format", "range": "Data!B1", "number_format": "0.0%"},
            {"op": "format", "range": "Data!C1", "number_format": "yyyy-mm-dd hh:mm"}, {"op": "format", "range": "Data!A3", "number_format": "# ?/?"},
            {"op": "format", "range": "Data!A5:C5", "number_format": "_($* #,##0.00_);_($* (#,##0.00);_($* \"-\"??_);_(@_)"},
            {"op": "format", "range": "Data!B6", "number_format": "h:mm AM/PM"}, {"op": "format", "range": "Data!B3", "number_format": "\"<\"@\">\""},
            {"op": "set", "range": "Data!A8", "values": [[193435.618019, 46321.999004], [3705.75992, 0.123456789123], [123456.789, 99999.5]]},
            {"op": "format", "range": "Data!A10:B10", "number_format": "#,##0.00000"}, {"op": "columns", "columns": "Data!B:B", "width": 5}, {"op": "columns", "columns": "Data!C:C", "width": 14},
        ])),
        case("borders", "A1:H12", json!([
            {"op": "format", "range": "Data!B2:C3", "borders": {"all": "thin"}}, {"op": "format", "range": "Data!E2:G4", "borders": {"outline": "medium #0000FF", "inside": "hair #808080"}},
            {"op": "format", "range": "Data!B6", "borders": {"top": "double", "bottom": "double #C00000"}}, {"op": "format", "range": "Data!C6", "borders": {"left": "thick", "right": "dashed"}},
            {"op": "format", "range": "Data!D6", "borders": {"bottom": "dotted"}}, {"op": "format", "range": "Data!E6", "borders": {"bottom": "dashDot"}},
            {"op": "format", "range": "Data!B8:D10", "borders": {"all": "double #008000"}, "fill": "#EEEEEE"}, {"op": "merge", "range": "Data!B8:C9"},
            {"op": "format", "range": "Data!F8:G10", "borders": {"outline": "thick #FF8800"}, "fill": "#DDEEFF"},
        ])).with_pixels(),
        case("alignment", "A1:F12", json!([
            {"op": "set", "range": "Data!A1", "values": [["left", "center", "right", 5, 6, true], ["top", "middle", "bottom", 7, 8, 9], ["in one", "in two", 12.5, "justify this text over lines please", "shrink this text to fit", "spread"]]},
            {"op": "format", "range": "Data!A1", "align": "left"}, {"op": "format", "range": "Data!B1", "align": "center"}, {"op": "format", "range": "Data!C1", "align": "right"},
            {"op": "format", "range": "Data!D1", "align": "left"}, {"op": "format", "range": "Data!E1", "align": "center"}, {"op": "rows", "rows": "Data!2:2", "height": 40},
            {"op": "format", "range": "Data!A2", "valign": "top"}, {"op": "format", "range": "Data!B2", "valign": "center"}, {"op": "format", "range": "Data!C2", "valign": "bottom"},
            {"op": "format", "range": "Data!A3", "indent": 1}, {"op": "format", "range": "Data!B3", "indent": 2}, {"op": "format", "range": "Data!C3", "indent": 2, "align": "right"},
            {"op": "format", "range": "Data!D3", "align": "justify", "wrap": true}, {"op": "format", "range": "Data!E3", "shrink": true}, {"op": "format", "range": "Data!F3", "align": "fill"},
            {"op": "set", "range": "Data!A5", "values": [["up", "down", "stack", "45 and long", "-30"], ["across three", null, null, null, "end"]]},
            {"op": "rows", "rows": "Data!5:5", "height": 60}, {"op": "format", "range": "Data!A5", "rotation": 90}, {"op": "format", "range": "Data!B5", "rotation": -90},
            {"op": "format", "range": "Data!C5", "rotation": 255}, {"op": "format", "range": "Data!D5", "rotation": 45, "fill": "#CCFFCC", "borders": {"outline": "thin"}}, {"op": "format", "range": "Data!E5", "rotation": -30},
            {"op": "format", "range": "Data!A6:C6", "align": "center_across"},
        ])).with_pixels(),
        case("wrapped text and rows that grow", "A1:D9", json!([
            {"op": "set", "range": "Data!A1", "values": [["A text that needs a few lines in its own cell", "two\nlines", "one"], ["Averyveryverylongwordthatfitsnowhere at all", 4, "x"], ["short", "wrapped but fixed, so that it is cut below", null]]},
            {"op": "format", "range": "Data!A1:B3", "wrap": true}, {"op": "rows", "rows": "Data!3:3", "height": 20}, {"op": "set", "range": "Data!D5", "value": "no\nwrap"},
            {"op": "set", "range": "Data!A6", "value": "Large"}, {"op": "format", "range": "Data!A6", "size": 30}, {"op": "set", "range": "Data!A7", "value": "a merged text that needs more than one line"},
            {"op": "merge", "range": "Data!A7:B7"}, {"op": "format", "range": "Data!A7", "wrap": true},
        ])),
        case("text that runs over", "A1:G8", json!([
            {"op": "set", "range": "Data!A1", "value": "This text is much longer than its own column and runs on"}, {"op": "set", "range": "Data!A2", "value": "This text is stopped by the next cell"},
            {"op": "set", "range": "Data!C2", "value": "stop"}, {"op": "set", "range": "Data!D3", "value": "Right text runs to the left"}, {"op": "format", "range": "Data!D3", "align": "right"},
            {"op": "set", "range": "Data!D4", "value": "Centered text runs to both sides of it"}, {"op": "format", "range": "Data!D4", "align": "center"}, {"op": "set", "range": "Data!B4", "value": "wall"},
            {"op": "set", "range": "Data!A5", "value": "Text that runs into a merged cell"}, {"op": "merge", "range": "Data!B5:C5"}, {"op": "set", "range": "Data!A6", "value": "Runs over a fill without content"},
            {"op": "format", "range": "Data!B6", "fill": "#AACCEE"}, {"op": "format", "range": "Data!A7", "fill": "#EECCAA"}, {"op": "set", "range": "Data!A7", "value": "From a filled cell on to others"},
        ])).with_pixels(),
        case("merged cells", "A1:F9", json!([
            {"op": "set", "range": "Data!A1", "values": block(9, 6)}, {"op": "merge", "range": "Data!B2:C4"}, {"op": "merge", "range": "Data!E1:F1"}, {"op": "merge", "range": "Data!A6:F6"}, {"op": "merge", "range": "Data!D7:D9"},
            {"op": "format", "range": "Data!B2", "align": "center", "valign": "center", "fill": "#FFC7CE"}, {"op": "format", "range": "Data!D7", "rotation": 90},
        ])),
        case("a part of merged cells", "C3:E5", json!([
            {"op": "set", "range": "Data!A1", "values": block(9, 6)}, {"op": "merge", "range": "Data!B2:D4"}, {"op": "format", "range": "Data!B2", "align": "center", "valign": "center", "fill": "#FFC7CE"},
        ])),
        case("rich text", "A1:C5", json!([
            {"op": "set", "range": "Data!A1", "values": [["Red and bold words"], ["wrapped rich text over a few lines"], ["H2O"]]},
            {"op": "format_text", "range": "Data!A1", "start": 1, "length": 3, "color": "#C00000"}, {"op": "format_text", "range": "Data!A1", "start": 9, "length": 4, "bold": true, "size": 16},
            {"op": "format_text", "range": "Data!A2", "start": 9, "length": 9, "italic": true, "underline": true}, {"op": "format", "range": "Data!A2", "wrap": true}, {"op": "format_text", "range": "Data!A3", "start": 2, "length": 1, "script": "sub"},
        ])),
        case("hidden rows and columns", "A1:G10", json!([
            {"op": "set", "range": "Data!A1", "values": block(10, 7)}, {"op": "rows", "rows": "Data!3:4", "hidden": true}, {"op": "columns", "columns": "Data!C:D", "hidden": true},
            {"op": "columns", "columns": "Data!F:F", "width": 2}, {"op": "merge", "range": "Data!B2:E5"}, {"op": "format", "range": "Data!B2:E5", "borders": {"outline": "medium"}}, {"op": "sheet_view", "sheet": "Data", "gridlines": false},
        ])),
        case("color scales, bars and icons", "A1:F7", json!([
            {"op": "set", "range": "Data!A1", "values": [[1, 5, 1, 10, -5, 0.1], [2, 4, 2, 20, 5, 0.5], [3, 3, 3, 30, 10, 0.9], [4, 2, 4, 40, -10, "x"], [5, 1, 5, 50, 0, 0.3], ["text", null, 6, 60, 3, 1]]},
            {"op": "conditional_format", "range": "Data!A1:A7", "rule": {"type": "color_scale", "colors": ["#F8696B", "#FFEB84", "#63BE7B"]}},
            {"op": "conditional_format", "range": "Data!B1:B7", "rule": {"type": "color_scale", "colors": ["#FFFFFF", "#0000FF"]}}, {"op": "conditional_format", "range": "Data!C1:C7", "rule": {"type": "data_bar", "color": "#638EC6"}},
            {"op": "conditional_format", "range": "Data!D1:D7", "rule": {"type": "icons", "set": "3Arrows"}}, {"op": "conditional_format", "range": "Data!E1:E7", "rule": {"type": "icons", "set": "5Quarters", "reverse": true}},
            {"op": "conditional_format", "range": "Data!F1:F7", "rule": {"type": "icons", "set": "3TrafficLights1"}},
        ])).with_pixels(),
        case("rules", "A1:F7", json!([
            {"op": "set", "range": "Data!A1", "values": sales()},
            {"op": "conditional_format", "range": "Data!C2:C7", "rule": {"type": "cell", "operator": "<", "value": 0}, "format": {"color": "#9C0006", "fill": "#FFC7CE"}},
            {"op": "conditional_format", "range": "Data!C2:C7", "rule": {"type": "top", "count": 2}, "format": {"bold": true}},
            {"op": "conditional_format", "range": "Data!D2:D7", "rule": {"type": "average"}, "format": {"fill": "#C6EFCE"}}, {"op": "conditional_format", "range": "Data!D2:D7", "rule": {"type": "average", "below": true}, "format": {"italic": true}},
            {"op": "conditional_format", "range": "Data!A2:B7", "rule": {"type": "duplicates"}, "format": {"color": "#0000FF"}}, {"op": "conditional_format", "range": "Data!A2:B7", "rule": {"type": "blanks"}, "format": {"fill": "#DDDDDD"}},
            {"op": "conditional_format", "range": "Data!A2:B7", "rule": {"type": "text", "operator": "contains", "text": "ea"}, "format": {"underline": true}},
            {"op": "conditional_format", "range": "Data!A2:E7", "rule": {"type": "formula", "formula": "$E2>0.4"}, "format": {"strike": true, "borders": {"bottom": "thin #FF0000"}}},
        ])),
        case("a table with totals", "A1:F9", json!([
            {"op": "set", "range": "Data!A1", "values": sales()}, {"op": "add_table", "range": "Data!A1:E7", "name": "Sales", "style": "TableStyleMedium2"},
            {"op": "change_table", "name": "Sales", "totals": true, "column_totals": {"Region": "Total", "Count": "sum"}, "first_column": true, "column_stripes": true},
        ])).with_pixels(),
        case("tables in light and dark", "A1:K9", json!([
            {"op": "set", "range": "Data!A1", "values": sales()}, {"op": "add_table", "range": "Data!A1:E7", "name": "One", "style": "TableStyleLight9"}, {"op": "set", "range": "Data!G1", "values": sales()},
            {"op": "add_table", "range": "Data!G1:K7", "name": "Two", "style": "TableStyleDark3"}, {"op": "change_table", "name": "Two", "last_column": true, "filter_button": false},
        ])),
        case("notes and links", "A1:F8", json!([
            {"op": "set", "range": "Data!A1", "values": block(5, 3)}, {"op": "note", "range": "Data!B2", "text": "Checked with the bank.", "author": "Finance"}, {"op": "note", "range": "Data!C3", "text": "Always open", "visible": true},
            {"op": "link", "range": "Data!A5", "address": "https://example.com/?a=1&b=\"2\"", "text": "Source"}, {"op": "link", "range": "Data!A4", "address": "#Data!B2", "text": "There"},
        ])),
        // Rust draws pictures that are turned as if they weren't.
        case("pictures", "A1:H14", json!([
            {"op": "set", "range": "Data!A1", "value": "x"}, {"op": "add_picture", "sheet": "Data", "at": "B2", "width": 80, "height": 40, "data": picture()},
            {"op": "add_picture", "sheet": "Data", "at": "E3", "dx": 4, "dy": 6, "width": 60, "height": 60, "data": picture(), "name": "Second"},
        ])).with_pixels(),
        case("shapes", "A1:J24", json!([
            {"op": "add_shape", "sheet": "Data", "type": "rectangle", "at": "A1", "width": 90, "height": 40, "text": "Box", "fill": "#1F3864", "color": "#FFFFFF"},
            {"op": "add_shape", "sheet": "Data", "type": "rounded_rectangle", "at": "C1", "width": 90, "height": 40, "text": "Two lines\nof text", "align": "center", "valign": "center"},
            {"op": "add_shape", "sheet": "Data", "type": "oval", "at": "E1", "width": 90, "height": 50, "fill": "#FFCC00", "transparency": 0.5, "line": "#FF0000", "line_width": 3},
            {"op": "add_shape", "sheet": "Data", "type": "text_box", "at": "G1", "width": 100, "height": 50, "text": "A text box with more text than fits into one line", "font": "Noto Sans", "size": 9, "italic": true},
            {"op": "add_shape", "sheet": "Data", "type": "line", "at": "A5", "width": 90, "height": 30, "line": "#00AA00", "line_width": 2, "dash": "dash"},
            {"op": "add_shape", "sheet": "Data", "type": "arrow", "at": "C5", "width": 90, "height": 30, "line_width": 1.5, "start_arrow": true}, {"op": "add_shape", "sheet": "Data", "type": "elbow", "at": "E5", "width": 90, "height": 30, "flip_vertical": true},
            {"op": "add_shape", "sheet": "Data", "type": "star", "at": "G5", "width": 60, "height": 60, "rotation": 20, "text": "5"}, {"op": "add_shape", "sheet": "Data", "type": "right_arrow", "at": "A9", "width": 90, "height": 40, "text": "Go", "flip_horizontal": true},
            {"op": "add_shape", "sheet": "Data", "type": "callout", "at": "C9", "width": 90, "height": 40, "text": "Hi", "bold": true, "underline": true}, {"op": "add_shape", "sheet": "Data", "type": "flowChartDecision", "at": "E9", "width": 90, "height": 60, "fill": "none", "text": "If?"},
            {"op": "add_shape", "sheet": "Data", "type": "chevron", "at": "A14", "width": 90, "height": 40, "dash": "dot"}, {"op": "add_shape", "sheet": "Data", "type": "curve", "at": "C14", "width": 90, "height": 40, "end_arrow": true},
            {"op": "add_shape", "sheet": "Data", "type": "button", "at": "E14", "width": 80, "height": 24, "text": "Press"}, {"op": "add_shape", "sheet": "Data", "type": "note", "at": "G14", "width": 70, "height": 60, "text": "N"},
        ])).with_pixels(),
        case("charts with columns and bars", "A1:J33", charts_of(&[
            ("column", json!({})), ("bar", json!({"labels": true})), ("column", json!({"stacked": true, "legend": "right", "x_title": "Kinds", "y_title": "Money"})), ("bar", json!({"stacked": true, "legend": "top"})),
        ])),
        case("charts with lines and areas", "A1:J33", charts_of(&[
            ("line", json!({"labels": true, "legend": "bottom"})), ("area", json!({"legend": "left"})), ("scatter", json!({"range": "Data!B1:C5"})), ("line", json!({"stacked": true, "legend": "none"})),
        ])),
        // Only values above zero: Rust leaves out slices of others, which Excel shows.
        case("round charts", "A1:J20", charts_of(&[("pie", json!({"labels": true, "range": "Data!A1:B3"})), ("doughnut", json!({"legend": "right", "range": "Data!A1:B3"}))])).with_pixels(),
        case("a slicer of a table", "A1:J16", json!([
            {"op": "set", "range": "Data!A1", "values": sales()}, {"op": "add_table", "range": "Data!A1:E7", "name": "Sales", "style": "TableStyleLight1"},
            {"op": "add_slicer", "table": "Sales", "field": "Region", "at": "G2", "columns": 2, "width": 160, "height": 120}, {"op": "slice", "slicer": "Region", "select": ["North"]},
        ])),
        case("a wide part that is made smaller", "A1:Z12", json!([{"op": "set", "range": "Data!A1", "values": block(2, 26)}])),
        Case { facts: None, ..case("a part in tiles", "A1:AH4", json!([{"op": "set", "range": "Data!A1", "values": block(1, 34)}, {"op": "columns", "columns": "Data!A:AH", "width": 12}])) },
        Case { facts: None, ..case("whole columns", "B:C", json!([{"op": "set", "range": "Data!A1", "values": block(4, 4)}])) },
        Case { facts: None, ..case("an empty part", "Z:Z", json!([{"op": "set", "range": "Data!A1", "values": block(2, 2)}])) },
        case("pages with titles and margins", "", json!([
            {"op": "set", "range": "Data!A1", "values": block(60, 4)}, {"op": "columns", "columns": "Data!B:B", "width": 60}, {"op": "columns", "columns": "Data!D:D", "width": 50},
            {"op": "page_setup", "sheet": "Data", "repeat_rows": "1:1", "repeat_columns": "A:A", "header": "&L&\"Noto Sans,Bold\"&A&C&\"Noto Sans,Regular\"&14Big &P of &N&R&\"Noto Sans,Italic\"&F", "footer": "&C&\"Noto Sans,Regular\"&KFF0000red && more"},
        ])).printed(4),
        case("pages in other directions", "", json!([
            {"op": "set", "range": "Data!A1", "values": block(40, 6)}, {"op": "page_setup", "sheet": "Data", "orientation": "landscape", "paper": "a4", "across_first": true, "gridlines": true, "headings": true, "center": true, "center_vertically": true,
             "row_breaks": [8, 21], "column_breaks": ["D"], "margins": {"left": 1, "right": 0.5, "top": 1.2, "bottom": 0.4}, "scale": 80, "first_page": 7, "footer": "&\"Noto Sans,Regular\"&P/&N"},
        ])).printed(3),
        case("pages that fit", "", json!([
            {"op": "set", "range": "Data!A1", "values": block(9, 18)}, {"op": "format", "range": "Data!A1:R1", "fill": "#4472C4", "color": "#FFFFFF"}, {"op": "page_setup", "sheet": "Data", "fit_width": 1, "fit_height": 0, "black_and_white": true},
        ])).printed(2),
        case("areas to print", "", json!([
            {"op": "set", "range": "Data!A1", "values": block(12, 6)}, {"op": "page_setup", "sheet": "Data", "print_area": "A1:B4,D2:E9"}, {"op": "rows", "rows": "Data!3:3", "hidden": true}, {"op": "add_sheet", "name": "Secret"},
            {"op": "set", "range": "Secret!A1", "value": "secret"}, {"op": "sheet_view", "sheet": "Secret", "hidden": true}, {"op": "add_sheet", "name": "More"}, {"op": "set", "range": "More!B2", "value": "more"},
        ])).printed(5),
    ];
    all.extend((0..2).map(random_case));
    all
}

pub fn random_case(seed: u64) -> Case {
    Case {
        name: "random edits",
        ..case("", "A1:J20", random_ops(seed))
    }
}

/// Numbers that only look random.
struct Dice(u64);

impl Dice {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x1234_5678_9ABC_DEF1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, end: usize) -> usize {
        ((self.next() >> 11) % end as u64) as usize
    }

    fn is(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn of<'a, T>(&mut self, all: &'a [T]) -> &'a T {
        &all[self.below(all.len())]
    }
}

const TEXTS: [&str; 12] = [
    "",
    "a",
    "Tea",
    "two\nlines",
    "A longer text with several words",
    "WWWWWWWWWWWWWWWW",
    "<b>&\"'",
    "ünïcödé",
    "12",
    "  spaces  ",
    "x\ty",
    "Donaudampfschifffahrtsgesellschaft",
];
const NUMBERS: [f64; 12] = [
    0.0,
    1.0,
    -1.0,
    2.5,
    1234.5678,
    -99999.0,
    1e15,
    1e-7,
    0.333_333_333_333,
    45000.5,
    12.0,
    100.0,
];
const FORMATS: [&str; 9] = [
    "General",
    "0.00",
    "#,##0;[Red]-#,##0",
    "0%",
    "yyyy-mm-dd",
    "@",
    "_(* #,##0.00_);_(* (#,##0.00)",
    "0.00E+00",
    "[Blue]0;;\"none\"",
];
const COLORS: [&str; 6] = [
    "#FF0000", "#00B050", "#FFFF00", "#4472C4", "#000000", "#F2F2F2",
];

fn random_ops(seed: u64) -> Json {
    let dice = &mut Dice::new(seed + 1);
    let cell = |dice: &mut Dice| {
        format!(
            "Data!{}{}",
            char::from(b'A' + dice.below(9) as u8),
            dice.below(18) + 1
        )
    };
    let mut ops = Vec::new();
    for _ in 0..40 {
        let at = cell(dice);
        let value = match dice.below(3) {
            0 => json!(dice.of(&NUMBERS)),
            _ => json!(dice.of(&TEXTS[1..])),
        };
        ops.push(json!({"op": "set", "range": at, "value": value}));
    }
    for _ in 0..30 {
        let at = cell(dice);
        let mut op = json!({"op": "format", "range": at});
        let color = *dice.of(&COLORS);
        match dice.below(12) {
            0 => op["fill"] = json!(color),
            1 => {
                op["borders"] = json!({"all": format!("{} {color}", dice.of(&["thin", "medium", "thick", "double", "dotted", "dashed", "hair"]))})
            }
            2 => op["wrap"] = json!(true),
            3 => {
                op["align"] = json!(dice.of(&[
                    "left",
                    "center",
                    "right",
                    "fill",
                    "justify",
                    "center_across"
                ]))
            }
            4 => op["rotation"] = json!(dice.of(&[90, 45, -45, 30, -90, 255])),
            5 => op["size"] = json!(dice.of(&[6, 9, 14, 20, 36])),
            6 => op["number_format"] = json!(dice.of(&FORMATS)),
            7 => op["shrink"] = json!(true),
            8 => op["valign"] = json!(dice.of(&["top", "center"])),
            9 => op["indent"] = json!(dice.below(4) + 1),
            10 => op["bold"] = json!(true),
            _ => op["color"] = json!(color),
        }
        ops.push(op);
    }
    if dice.is(70) {
        ops.push(json!({"op": "merge", "range": *dice.of(&["Data!B2:C4", "Data!D5:F5", "Data!A10:A13"])}));
        ops.push(json!({"op": "merge", "range": *dice.of(&["Data!G7:H9", "Data!E12:F13", "Data!C16:G16"])}));
    }
    ops.push(json!({"op": "columns", "columns": *dice.of(&["Data!A:A", "Data!C:D", "Data!F:F"]), "width": *dice.of(&[2, 4, 20, 40])}));
    ops.push(json!({"op": "rows", "rows": *dice.of(&["Data!2:3", "Data!7:7"]), "height": *dice.of(&[3, 10, 50])}));
    if dice.is(50) {
        ops.push(json!({"op": "columns", "columns": *dice.of(&["Data!B:B", "Data!E:E"]), "hidden": true}));
    }
    Json::Array(ops)
}

fn color(dice: &mut Dice) -> [u8; 3] {
    [0; 3].map(|_| dice.of(&[0, 64, 128, 200, 255]).to_owned())
}

fn random_style(dice: &mut Dice) -> Style {
    let mut style = Style::default();
    style.font.name = BUNDLED_FAMILY.into();
    let lines = LineStyle::NAMES;
    let edge = |dice: &mut Dice| {
        let line = dice.of(&lines).1;
        dice.is(30).then(|| Edge {
            style: line,
            color: color(dice),
        })
    };
    style.borders = Borders {
        left: edge(dice),
        right: edge(dice),
        top: edge(dice),
        bottom: edge(dice),
        diagonal_up: edge(dice),
        diagonal_down: None,
    };
    style.font.bold = dice.is(30);
    style.font.italic = dice.is(20);
    style.font.underline = dice.is(20);
    style.font.strike = dice.is(10);
    style.font.size = *dice.of(&[11.0, 8.0, 14.0, 22.5]);
    style.font.script = *dice.of(&[0, 0, 0, 1, -1]);
    style.font.color = dice.is(40).then(|| color(dice));
    style.fill = match dice.below(4) {
        0 => Some(CellFill::Solid(color(dice))),
        1 => Some(CellFill::Gradient(
            45.0,
            vec![(0.0, color(dice)), (1.0, color(dice))],
        )),
        _ => None,
    };
    style.number_format = (*dice.of(&FORMATS)).into();
    style.align.horizontal = *dice.of(&[
        HAlign::General,
        HAlign::General,
        HAlign::Left,
        HAlign::Center,
        HAlign::Right,
        HAlign::Fill,
        HAlign::Justify,
        HAlign::CenterAcross,
    ]);
    style.align.vertical = *dice.of(&[VAlign::Bottom, VAlign::Bottom, VAlign::Center, VAlign::Top]);
    style.align.wrap = dice.is(25);
    style.align.indent = *dice.of(&[0, 0, 0, 1, 3]);
    style.align.rotation = *dice.of(&[0, 0, 0, 0, 45, 90, -90]);
    style
}

fn limit(dice: &mut Dice) -> CondValue {
    match dice.below(6) {
        0 => CondValue::Min,
        1 => CondValue::Max,
        2 => CondValue::Number(*dice.of(&NUMBERS)),
        3 => CondValue::Percent(dice.below(101) as f64),
        4 => CondValue::Percentile(dice.below(101) as f64),
        _ => CondValue::Formula((*dice.of(&["$A$1", "1+1", "\"x\"", "1/0", "SUM(A1:B3)"])).into()),
    }
}

fn random_rule(dice: &mut Dice) -> CondKind {
    let formulas = ["2", "$A$1", "\"Tea\"", "A1", "1/0", "SUM(", "B2*2"];
    match dice.below(13) {
        0 | 1 => {
            let op = *dice.of(&[
                "equal",
                "notEqual",
                "greaterThan",
                "lessThanOrEqual",
                "between",
                "notBetween",
                "lessThan",
                "greaterThanOrEqual",
                "odd",
            ]);
            CondKind::CellIs(
                op.into(),
                vec![(*dice.of(&formulas)).into(), (*dice.of(&formulas)).into()],
            )
        }
        2 | 3 => CondKind::Expression(
            (*dice.of(&[
                "A1>1",
                "MOD(ROW(),2)=0",
                "ISNUMBER(A1)",
                "$A1=\"Tea\"",
                "1/0",
                "COUNTIF($A$1:$D$9,A1)>1",
                "nope",
            ]))
            .into(),
        ),
        4 => CondKind::ColorScale(
            (0..dice.below(3) + 1)
                .map(|_| (limit(dice), color(dice)))
                .collect(),
        ),
        5 => CondKind::DataBar {
            low: limit(dice),
            high: limit(dice),
            color: color(dice),
            show_value: dice.is(70),
        },
        6 => CondKind::IconSet {
            name: (*dice.of(&[
                "3Arrows",
                "3TrafficLights1",
                "4Rating",
                "5Quarters",
                "3Stars",
                "5Boxes",
                "3Flags",
                "3Symbols",
                "4RedToBlack",
                "3Triangles",
                "Mine",
            ]))
            .into(),
            thresholds: (0..dice.below(4) + 2).map(|_| limit(dice)).collect(),
            reverse: dice.is(30),
            show_value: dice.is(70),
        },
        7 => CondKind::Top {
            rank: dice.below(9) as u32,
            percent: dice.is(50),
            bottom: dice.is(50),
        },
        8 => CondKind::AboveAverage {
            above: dice.is(50),
            or_equal: dice.is(50),
            deviations: dice.below(3) as u32,
        },
        9 => CondKind::Duplicates {
            unique: dice.is(50),
        },
        10 => {
            let op = *dice.of(&["contains", "notContains", "beginsWith", "endsWith"]);
            CondKind::Text(op.into(), (*dice.of(&["e", "T", "a", "12"])).into())
        }
        11 => CondKind::Blanks(dice.is(50)),
        _ => CondKind::Errors(dice.is(50)),
    }
}

fn random_area(dice: &mut Dice) -> Area {
    let mut corner = || (dice.below(16) as u32, dice.below(7) as u32);
    Area::new(corner(), corner())
}

/// Only what matters for its looks.
fn random_pivot(dice: &mut Dice) -> Pivot {
    let mut area = random_area(dice);
    area.top += 3;
    area.bottom += 4;
    let levels = dice.below(3) + 1;
    let line = |dice: &mut Dice| {
        let (kind, length) = match dice.below(7) {
            0 => (LineKind::Grand, 0),
            1 => (LineKind::Subtotal(None), dice.below(levels) + 1),
            2 => (LineKind::Blank, 0),
            _ => (LineKind::Item, dice.below(levels) + 1),
        };
        Line {
            kind,
            path: vec![0; length],
            data: 0,
        }
    };
    let cache = Cache {
        id: 1,
        part: String::new(),
        records_part: None,
        source: Source::Name("Source".into()),
        fields: Vec::new(),
        calculated: Vec::new(),
        obstacle: None,
    };
    let page = Page {
        field: 0,
        item: None,
    };
    let style = format!(
        "PivotStyle{}{}",
        dice.of(&["Light", "Medium", "Dark"]),
        dice.below(29) + 1
    );
    Pivot {
        name: "Pivot".into(),
        part: String::new(),
        cache: Arc::new(cache),
        date1904: false,
        area,
        first_header_row: 0,
        first_data_row: dice.below(3) as u32,
        first_data_col: dice.below(3) as u32,
        fields: Vec::new(),
        sliced: Vec::new(),
        rows: vec![PivotAxis::Field(0); levels],
        columns: Vec::new(),
        pages: vec![page; dice.below(3)],
        page_wrap: dice.below(3) as u32,
        page_across: dice.is(30),
        data: Vec::new(),
        filters: Vec::new(),
        total_row: true,
        total_column: true,
        show_headers: true,
        indent: 0,
        merge_labels: false,
        compact: true,
        outline: true,
        fits_columns: true,
        hides_values_row: true,
        captions: Captions::default(),
        style: PivotStyle {
            name: dice.is(95).then(|| style.into()),
            row_headers: dice.is(80),
            column_headers: dice.is(80),
            row_stripes: dice.is(50),
            column_stripes: dice.is(40),
        },
        row_lines: (0..dice.below(12)).map(|_| line(dice)).collect(),
        column_lines: Vec::new(),
        obstacle: None,
    }
}

pub fn random_book(seed: u64) -> Workbook {
    let dice = &mut Dice::new(seed + 100);
    let mut book = Workbook::new(FileKind::Xlsx);
    book.theme = theme();
    book.styles[0].font.name = BUNDLED_FAMILY.into();
    book.styles.extend((0..8).map(|_| random_style(dice)));
    let mut sheet = Sheet {
        name: "Data".into(),
        ..Sheet::default()
    };
    for _ in 0..60 {
        let (row, col) = (dice.below(16) as u32, dice.below(7) as u32);
        let cell = sheet.cell_mut(row, col);
        cell.style = dice.below(9) as u32;
        cell.value = match dice.below(8) {
            0..3 => Value::Number(*dice.of(&NUMBERS)),
            3..6 => Value::text(dice.of(&TEXTS)),
            6 => Value::Bool(dice.is(50)),
            _ => Value::Error(ErrorKind::Na),
        };
        if dice.is(4) {
            let mut font = Font {
                name: BUNDLED_FAMILY.into(),
                ..Font::default()
            };
            font.bold = true;
            font.color = Some(color(dice));
            cell.value = Value::text("rich text");
            cell.extra_mut().rich = vec![
                RichRun {
                    text: "rich ".into(),
                    font: None,
                },
                RichRun {
                    text: "text".into(),
                    font: Some(font),
                },
            ];
        }
    }
    for row in 0..16 {
        if dice.is(15) {
            let own = sheet.rows.row_mut(row);
            own.height = dice.is(60).then(|| *dice.of(&[4.0, 22.0, 60.0]));
            own.hidden = dice.is(30);
            own.style = dice.is(50).then(|| dice.below(9) as u32);
        }
    }
    for col in 0..7 {
        if dice.is(25) {
            sheet.columns.push(ColumnSpan {
                first: col,
                last: if col == 6 && dice.is(50) { 16_383 } else { col },
                width: dice.is(70).then(|| *dice.of(&[0.5, 3.0, 12.5, 30.0])),
                hidden: dice.is(20),
                level: 0,
                collapsed: false,
                style: dice.is(40).then(|| dice.below(9) as u32),
            });
        }
    }
    for i in 0..dice.below(6) {
        let areas = (0..dice.below(2) + 1).map(|_| random_area(dice)).collect();
        let look = random_style(dice);
        sheet.conditional.push(CondRule {
            areas,
            kind: random_rule(dice),
            priority: (i % 3) as i64,
            stop: dice.is(20),
            change: StyleChange {
                bold: dice.is(30).then(|| dice.is(70)),
                italic: dice.is(20).then_some(true),
                underline: None,
                strike: None,
                color: look.font.color,
                fill: look.fill,
                borders: look.borders,
                number_format: dice.is(20).then_some(look.number_format),
            },
        });
    }
    let mut merges: Vec<Area> = Vec::new();
    for _ in 0..dice.below(5) {
        let area = random_area(dice);
        if area.cells() > 1 && merges.iter().all(|m| m.intersect(area).is_none()) {
            merges.push(area);
        }
    }
    sheet.merges = merges;
    if dice.is(60) {
        let style = format!(
            "TableStyle{}{}",
            dice.of(&["Light", "Medium", "Dark"]),
            dice.below(28) + 1
        );
        sheet.tables.push(Table {
            name: "T".into(),
            area: random_area(dice),
            header_rows: dice.below(2) as u32,
            totals_rows: dice.below(2) as u32,
            style: Some(style),
            row_stripes: dice.is(70),
            col_stripes: dice.is(40),
            first_column: dice.is(40),
            last_column: dice.is(40),
            shows_filter: dice.is(50),
            ..Table::default()
        });
    }
    sheet.view.hide_zeros = dice.is(20);
    sheet.default_row_height = dice.is(20).then_some(18.0);
    sheet.default_col_width = dice.is(20).then_some(12.0);
    if dice.is(50) {
        sheet.pivots.push(Arc::new(random_pivot(dice)));
    }
    book.sheets.push(sheet);
    book
}

pub fn theme() -> Theme {
    Theme {
        major_font: BUNDLED_FAMILY.into(),
        minor_font: BUNDLED_FAMILY.into(),
        ..crate::sheets::write::new_theme()
    }
}

fn series(name: &str, values: &[Option<f64>]) -> Series {
    Series {
        name: name.into(),
        categories: ["Jan", "Feb", "Mar", "Apr", "May and June"]
            .map(Into::into)
            .into(),
        values: values.to_vec(),
        ..Series::default()
    }
}

fn plot(kind: PlotKind, series: Vec<Series>) -> Plot {
    Plot {
        kind,
        series,
        secondary: false,
        gap: 80.0,
    }
}

pub fn charts() -> Vec<(String, Chart)> {
    let n = |values: [f64; 5]| values.map(Some).to_vec();
    let usual = || {
        vec![
            series("First", &n([3.0, 7.5, -2.0, 11.0, 4.0])),
            series(
                "Second",
                &[Some(2.0), None, Some(6.0), Some(1.0), Some(8.0)],
            ),
        ]
    };
    let lines = Axis {
        gridlines: true,
        ..Axis::default()
    };
    let base = |plots: Vec<Plot>| Chart {
        title: "Title".into(),
        plots,
        legend: Some(LegendPlace::Bottom),
        value_axis: lines.clone(),
        ..Chart::default()
    };
    let mut all = Vec::new();
    type Kind = (&'static str, fn(Stacking) -> PlotKind);
    let kinds: [Kind; 4] = [
        ("column", PlotKind::Column),
        ("bar", PlotKind::Bar),
        ("line", PlotKind::Line),
        ("area", PlotKind::Area),
    ];
    for (name, kind) in kinds {
        for stacking in [Stacking::None, Stacking::Stacked, Stacking::Percent] {
            let mut own = base(vec![plot(kind(stacking), usual())]);
            own.plots[0].series[0].labels = stacking == Stacking::Stacked;
            all.push((format!("{name} {stacking:?}"), own));
        }
    }
    for (name, hole) in [("pie", 0.0), ("doughnut", 0.5)] {
        let mut own = base(vec![plot(
            PlotKind::Pie(hole),
            vec![series("One", &n([3.0, 7.5, 2.0, 11.0, 4.0]))],
        )]);
        own.plots[0].series[0].labels = true;
        own.plots[0].series[0].percent_labels = hole == 0.0;
        own.plots[0].series[0].point_colors = vec![(1, [1, 2, 3])];
        own.legend = Some(LegendPlace::Right);
        all.push((name.into(), own));
    }
    for is_joined in [true, false] {
        let mut own = base(vec![plot(PlotKind::Scatter(is_joined), usual())]);
        own.plots[0].series[0].xs = n([1.0, 2.5, 4.0, 8.0, 9.5]);
        own.plots[0].series[0].markers = true;
        own.plots[0].series[1].smooth = true;
        own.category_axis.title = "Across".into();
        own.value_axis.title = "Up".into();
        all.push((format!("scatter {is_joined}"), own));
    }
    let mut own = base(vec![
        plot(PlotKind::Column(Stacking::None), usual()),
        plot(
            PlotKind::Line(Stacking::None),
            vec![series("Share", &n([0.1, 0.5, 0.3, 0.9, 0.2]))],
        ),
    ]);
    own.plots[1].secondary = true;
    own.plots[1].series[0].format = "0%".into();
    own.plots[1].series[0].markers = true;
    own.plots[1].series[0].width = Some(3.5);
    own.plots[1].series[0].color = Some([200, 0, 100]);
    own.second_axis.title = "Second".into();
    all.push(("two axes".into(), own.clone()));
    own.legend = Some(LegendPlace::Left);
    // Rust only turns the values of bars that lie on their side, so they stay as they are here.
    own.category_axis.reversed = true;
    own.value_axis.min = Some(-5.0);
    own.value_axis.max = Some(12.0);
    own.value_axis.step = Some(4.0);
    own.value_axis.format = "0.0".into();
    own.category_axis.gridlines = true;
    all.push(("backwards with limits".into(), own));
    let mut own = base(vec![plot(
        PlotKind::Line(Stacking::None),
        vec![series("Powers", &n([1.0, 20.0, 300.0, 4000.0, 50_000.0]))],
    )]);
    own.value_axis.log = Some(10.0);
    own.legend = Some(LegendPlace::Top);
    all.push(("powers".into(), own.clone()));
    own.value_axis.hidden = true;
    own.category_axis.bare = true;
    own.title = String::new();
    own.legend = None;
    all.push(("without axes".into(), own));
    let mut own = base(vec![plot(PlotKind::Column(Stacking::None), Vec::new())]);
    all.push(("without series".into(), own.clone()));
    own.plots[0].series = vec![series("", &[None, None])];
    all.push(("without values".into(), own));
    let many = Series {
        name: "Many".into(),
        categories: (0..60).map(|i| format!("Category {i}")).collect(),
        values: (0..60).map(|i| Some(f64::from(i * 7 % 23) * 1e6)).collect(),
        ..Series::default()
    };
    all.push((
        "many names".into(),
        base(vec![plot(
            PlotKind::Column(Stacking::None),
            vec![many.clone()],
        )]),
    ));
    all.push((
        "many bars".into(),
        base(vec![plot(PlotKind::Bar(Stacking::None), vec![many])]),
    ));
    all
}

pub fn slicers() -> Vec<(String, Slicer, (f32, f32))> {
    let items = |count: usize| {
        (0..count)
            .map(|i| Choice {
                text: format!("Item number {i}"),
                chosen: i % 3 == 0,
                empty: i % 4 == 1,
            })
            .collect::<Vec<_>>()
    };
    let buttons = |columns, count| Slicer {
        caption: "Region".into(),
        shows_caption: true,
        face: Face::Buttons(Buttons {
            columns,
            row_height: 19.0,
            items: items(count),
        }),
        ..Slicer::default()
    };
    let mut all = vec![
        ("one column".to_owned(), buttons(1, 5), (140.0, 180.0)),
        ("three columns".to_owned(), buttons(3, 14), (260.0, 90.0)),
        ("no items".to_owned(), buttons(2, 0), (100.0, 60.0)),
        ("tiny".to_owned(), buttons(2, 4), (12.0, 9.0)),
    ];
    let mut own = buttons(2, 6);
    own.shows_caption = false;
    all.push(("without a caption".to_owned(), own, (150.0, 100.0)));
    for style in [
        "SlicerStyleLight3",
        "SlicerStyleDark2",
        "SlicerStyleOther1",
        "SlicerStyleLight9",
    ] {
        let mut own = buttons(1, 3);
        own.style = Some(style.into());
        all.push((style.to_owned(), own, (120.0, 90.0)));
    }
    for level in [Level::Years, Level::Quarters, Level::Months, Level::Days] {
        let own = Slicer {
            caption: "When".into(),
            shows_caption: true,
            style: Some("TimeSlicerStyleLight2".into()),
            face: Face::Timeline(Timeline {
                level,
                chosen: (level != Level::Years).then_some((45_350.0, 45_400.0)),
                first: 45_000.0,
                end: 45_800.0,
                scroll: 45_340.0,
                date1904: false,
            }),
            ..Slicer::default()
        };
        all.push((format!("timeline by {level:?}"), own, (300.0, 110.0)));
    }
    all
}

/// The same as `bench_sheet` in `blood/sheet_layout/src/benches.blood`.
pub fn large_book(rows: u32, has_rules: bool) -> Workbook {
    let mut book = Workbook::new(FileKind::Xlsx);
    book.theme = theme();
    book.styles = vec![Style::default()];
    book.styles[0].font.name = BUNDLED_FAMILY.into();
    let mut sheet = Sheet {
        name: "Data".into(),
        ..Sheet::default()
    };
    for row in 0..rows {
        for col in 0..4 {
            let value = (u64::from(row) * 7919 + u64::from(col) * 31) % 100_003;
            sheet.cell_mut(row, col).value = Value::Number(value as f64);
        }
        sheet.cell_mut(row, 4).value = Value::text(format!("Item {}", row % 1000));
    }
    for start in [0, 900_000] {
        for row in start..start + 60 {
            for col in 5..25 {
                sheet.cell_mut(row, col).value = Value::Number(f64::from(row % 100 * col) / 4.0);
            }
        }
    }
    if has_rules {
        for i in 0..50u32 {
            let kind = match i % 5 {
                0 => {
                    CondKind::ColorScale(vec![(CondValue::Min, [255; 3]), (CondValue::Max, [0; 3])])
                }
                1 => CondKind::Top {
                    rank: 10,
                    percent: false,
                    bottom: false,
                },
                2 => CondKind::Duplicates { unique: false },
                3 => CondKind::Expression(format!("AND(A1>{},MOD(ROW(),3)=0)", i * 100)),
                _ => CondKind::CellIs("greaterThan".into(), vec![format!("$B$1+{i}")]),
            };
            sheet.conditional.push(CondRule {
                areas: vec![Area::new((0, i % 2), (rows - 1, i % 2))],
                kind,
                priority: 0,
                stop: false,
                change: StyleChange {
                    fill: Some(CellFill::Solid([255, 235, i as u8])),
                    ..StyleChange::default()
                },
            });
        }
        sheet.tables.push(Table {
            name: "T".into(),
            area: Area::new((0, 0), (rows - 1, 4)),
            header_rows: 1,
            row_stripes: true,
            style: Some("TableStyleMedium2".into()),
            ..Table::default()
        });
    }
    book.sheets.push(sheet);
    book
}

/// A line through 100,000 points.
pub fn large_chart() -> (Chart, Workbook) {
    let mut book = Workbook::new(FileKind::Xlsx);
    book.styles = vec![Style::default()];
    let values = (0..100_000u64).map(|row| Some((row * 7919 % 1009) as f64));
    let series = Series {
        categories: Vec::new(),
        ..series("", &values.collect::<Vec<_>>())
    };
    let chart = Chart {
        title: "Points".into(),
        plots: vec![plot(PlotKind::Line(Stacking::None), vec![series])],
        ..Chart::default()
    };
    (chart, book)
}
