//! Cells as an HTML table.

use super::*;
use crate::sheets::html::{MAX_CELLS, table};
use crate::sheets::layout::Metrics;
use crate::sheets::looks::Looks;

fn html(ops: Json, area: &str) -> Option<String> {
    let book = read(&edit(&new_book(&["Data"]), ops).bytes);
    let metrics = Metrics::new(&book, &book.sheets[0]);
    table(&Looks::new(&book, 0), &metrics, Area::parse(area).unwrap())
}

/// The cells of each row, from their opening tags on.
fn cells(html: &str) -> Vec<Vec<&str>> {
    let rows = html.split("<tr>").skip(1);
    rows.map(|r| r.split("<td").skip(1).collect()).collect()
}

#[test]
fn a_table_shows_values_as_the_sheet_does() {
    let html = html(
        json!([
            {"op": "set", "range": "Data!A1", "values": [["<b>&\"", 1234.5], ["two\nlines", true]]},
            {"op": "format", "range": "Data!B1", "number_format": "$#,##0.00"},
            {"op": "format", "range": "Data!A1", "bold": true, "italic": true, "underline": true, "color": "#C00000", "fill": "#FFF2CC", "align": "center"},
        ]),
        "A1:B2",
    )
    .unwrap();
    let cells = cells(&html);
    let first = cells[0][0];
    for part in [
        "font-weight:bold;",
        "font-style:italic;",
        "text-decoration:underline;",
        "color:#c00000;",
        "background-color:#fff2cc;",
        "text-align:center;",
        ">&lt;b&gt;&amp;&quot;</td>",
    ] {
        assert!(first.contains(part), "{part} in {first}");
    }
    // Numbers are on the right without being told to.
    assert!(cells[0][1].contains("text-align:right;"));
    assert!(cells[0][1].contains(">$1,234.50</td>"));
    assert!(!cells[0][1].contains("bold"));
    assert!(cells[1][0].contains(">two<br>lines</td>"));
    assert!(cells[1][1].contains("text-align:center;") && cells[1][1].contains(">TRUE</td>"));
}

#[test]
fn merged_and_hidden_cells_keep_the_table_even() {
    let ops = json!([
        {"op": "set", "range": "Data!A1", "values": [["Title", null, null], [1, 2, 3], [null, 5, 6], [null, 8, 9]]},
        {"op": "merge", "range": "Data!A1:C1"},
        {"op": "merge", "range": "Data!A2:A4"},
        {"op": "rows", "rows": "Data!3:3", "hidden": true},
        {"op": "columns", "columns": "Data!B:B", "hidden": true},
    ]);
    let whole = html(ops.clone(), "A1:C4").unwrap();
    let whole = cells(&whole);
    let count: Vec<usize> = whole.iter().map(Vec::len).collect();
    assert_eq!(count, [1, 2, 1]);
    assert!(whole[0][0].starts_with(" colspan=\"2\"") && whole[0][0].contains(">Title<"));
    assert!(whole[1][0].starts_with(" rowspan=\"2\"") && whole[1][0].contains(">1<"));
    assert!(whole[2][0].contains(">9<"));
    // A part of a merge is not wider than what was copied.
    let part = html(ops, "C1:C2").unwrap();
    assert!(cells(&part)[0][0].contains(">Title<") && !part.contains("colspan"));
}

#[test]
fn whole_columns_end_with_the_content_and_large_blocks_are_left_out() {
    let ops = json!([{"op": "set", "range": "Data!A1", "values": [[1], [2]]}]);
    let columns = html(ops, "A:C").unwrap();
    assert_eq!(cells(&columns).len(), 2);
    let ops = json!([{"op": "set", "range": "Data!A1", "value": 1}, {"op": "set", "range": format!("Data!A{}", MAX_CELLS + 1), "value": 1}]);
    assert_eq!(html(ops, "A:A"), None);
}

#[test]
fn a_font_name_cannot_add_other_styles() {
    let ops = json!([
        {"op": "set", "range": "Data!A1", "value": "x"},
        {"op": "format", "range": "Data!A1", "font": "A';background:url(//x.example)\"><img>", "size": 20},
    ]);
    let html = html(ops, "A1").unwrap();
    assert!(html.contains("font-size:20pt;"), "{html}");
    assert!(!html.contains("url(") && !html.contains("<img") && !html.contains("';b"));
}

#[test]
fn borders_are_those_that_the_sheet_shows() {
    let ops = json!([
        {"op": "set", "range": "Data!A1", "values": [["Title", null], [1, 2]]},
        {"op": "merge", "range": "Data!A1:B1"},
        {"op": "format", "range": "Data!A1:B1", "borders": {"outline": "medium #112233"}},
        {"op": "format", "range": "Data!A2", "borders": {"bottom": "double #000000", "left": "dotted #FF0000"}},
    ]);
    let html = html(ops, "A1:B2").unwrap();
    let cells = cells(&html);
    for side in ["top", "right", "bottom", "left"] {
        let line = format!("border-{side}:2px solid #112233;");
        assert!(cells[0][0].contains(&line), "{line} in {}", cells[0][0]);
    }
    assert!(
        cells[1][0].contains("border-bottom:3px double #000000;border-left:1px dotted #ff0000;"),
        "{}",
        cells[1][0]
    );
    assert!(!cells[1][1].contains("border-bottom"), "{}", cells[1][1]);
}
