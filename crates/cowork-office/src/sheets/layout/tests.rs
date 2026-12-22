use serde_json::json;

use super::*;
use crate::sheets::edit::{edit_xlsx, parse_ops};
use crate::sheets::write::blank_xlsx;

fn made(ops: serde_json::Value) -> Vec<u8> {
    let blank = blank_xlsx(&["Data".to_owned()]).unwrap();
    edit_xlsx(&blank, &parse_ops(&ops).unwrap()).unwrap().bytes
}

fn drawn(bytes: &[u8]) -> LaidOut {
    pages(bytes, "book.xlsx", PageSelection::ALL).unwrap()
}

fn pixel(page: &Page, x: f32, y: f32) -> [u8; 3] {
    let picture = crate::render::rasterize(
        page,
        crate::render::RasterOptions {
            scale: 1.0,
            ..Default::default()
        },
    )
    .unwrap();
    let at = (y as usize * picture.width as usize + x as usize) * 4;
    [picture.rgba[at], picture.rgba[at + 1], picture.rgba[at + 2]]
}

fn numbers(rows: u32, cols: u32) -> serde_json::Value {
    (0..rows)
        .map(|r| {
            (0..cols)
                .map(|c| json!(format!("r{}c{}", r + 1, c + 1)))
                .collect()
        })
        .collect::<Vec<serde_json::Value>>()
        .into()
}

#[test]
fn long_sheets_are_cut_into_pages_that_repeat_their_titles() {
    let bytes = made(json!([
        {"op": "set", "range": "Data!A1", "values": numbers(120, 3)},
        {"op": "page_setup", "sheet": "Data", "repeat_rows": "1:1", "header": "&L&A&R&P/&N"},
    ]));
    let all = drawn(&bytes);
    assert_eq!((all.pages.len(), all.total), (3, 3));
    assert_eq!(all.pages[0].label, "Data, page 1 (A1:C45)");
    let second = all.pages[1].page.text();
    assert!(second.contains("r1c1") && second.contains("r46c1") && !second.contains("r45c1"));
    assert!(second.contains("Data") && second.contains("2/3"));
    // Choosing a page gives the same page.
    let one = pages(&bytes, "book.xlsx", PageSelection::one(1)).unwrap();
    assert_eq!((one.total, one.pages[0].index), (3, 1));
    assert_eq!(one.pages[0].page.text(), second);
}

#[test]
fn a_wide_sheet_can_be_fitted_to_one_page() {
    let set = json!({"op": "set", "range": "Data!A1", "values": numbers(5, 20)});
    assert_eq!(drawn(&made(json!([set]))).total, 2);
    let fit = json!({"op": "page_setup", "sheet": "Data", "fit_width": 1, "fit_height": 0});
    let all = drawn(&made(json!([set, fit])));
    assert_eq!(all.total, 1);
    assert!(all.pages[0].page.text().contains("r5c20"));
}

#[test]
fn print_areas_hidden_rows_and_hidden_sheets_are_respected() {
    let all = drawn(&made(json!([
        {"op": "set", "range": "Data!A1", "values": numbers(6, 4)},
        {"op": "page_setup", "sheet": "Data", "print_area": "A1:B4"},
        {"op": "rows", "rows": "Data!2:2", "hidden": true},
        {"op": "add_sheet", "name": "Secret"},
        {"op": "set", "range": "Secret!A1", "value": "secret"},
        {"op": "sheet_view", "sheet": "Secret", "hidden": true},
    ])));
    let text: String = all.pages.iter().map(|p| p.page.text()).collect();
    assert!(text.contains("r4c2"));
    for hidden in ["r2c1", "r5c1", "r1c3", "secret"] {
        assert!(!text.contains(hidden), "{hidden}");
    }
    assert_eq!(all.notes, ["1 hidden sheet(s) are not drawn."]);
}

#[test]
fn numbers_that_do_not_fit_never_look_like_other_numbers() {
    let all = drawn(&made(json!([
        {"op": "set", "range": "Data!A1", "values": [[1234567.891], [1234567.891]]},
        {"op": "format", "range": "Data!A2", "number_format": "#,##0.00"},
        {"op": "columns", "columns": "Data!A:A", "width": 8},
    ])));
    let text = all.pages[0].page.text();
    let mut words = text.split_whitespace();
    assert_eq!(words.next(), Some("1234568"));
    assert!(words.next().unwrap().chars().all(|c| c == '#'), "{text}");
}

#[test]
fn general_numbers_are_rounded_to_their_column_at_full_size() {
    let values = [
        193_435.618_019,
        46_321.999_004,
        3_705.759_92,
        236_048.089_737,
        0.123_456_789_123,
    ];
    let rows: Vec<_> = values.iter().map(|v| json!(["x", v])).collect();
    let bytes = made(json!([{"op": "set", "range": "Data!A1", "values": rows}]));
    let page = &drawn(&bytes).pages[0].page;
    let text = page.text();
    let shown: Vec<f64> = (text.split_whitespace())
        .filter_map(|t| t.parse().ok())
        .collect();
    assert_eq!(shown.len(), values.len(), "{text}");
    for (shown, value) in shown.iter().zip(values) {
        assert!((shown - value).abs() < 0.06, "{shown} for {value}");
    }
    let mut sizes = Vec::new();
    fn runs(ops: &[Op], sizes: &mut Vec<f32>) {
        for op in ops {
            match op {
                Op::Glyphs(run) => sizes.push(run.size),
                Op::Group { ops, .. } => runs(ops, sizes),
                _ => {}
            }
        }
    }
    runs(&page.ops, &mut sizes);
    assert!(
        sizes.len() >= 10 && sizes.iter().all(|s| *s == sizes[0]),
        "{sizes:?}"
    );
}

#[test]
fn fills_borders_and_merged_cells_are_where_they_belong() {
    let bytes = made(json!([
        {"op": "set", "range": "Data!B2", "value": "x"},
        {"op": "merge", "range": "Data!B2:C3"},
        {"op": "format", "range": "Data!B2:C3", "fill": "#00FF00", "borders": {"outline": "thick #FF0000"}},
    ]));
    let laid = range(
        &bytes,
        "b.xlsx",
        Some("data"),
        Area::parse("A1:D5"),
        PageSelection::ALL,
    )
    .unwrap();
    assert_eq!(laid.pages[0].label, "Data!A1:D5");
    let page = &laid.pages[0].page;
    let (left, top) = heading_size(4);
    let (left, top) = (left as f32, top as f32);
    let width = crate::sheets::model::chars_to_points(9.140_625);
    // The middle of the merged cells, where a line would be if they were not merged.
    assert_eq!(pixel(page, left + width * 2.0, top + 20.0), [0, 255, 0]);
    assert_eq!(pixel(page, left + width, top + 30.0), [255, 0, 0]);
    assert_eq!(pixel(page, left + width / 2.0, top + 7.0), [255, 255, 255]);
}

#[test]
fn a_width_for_many_columns_counts_beyond_the_last_filled_one() {
    let bytes = made(json!([
        {"op": "set", "range": "Data!A1", "value": "x"},
        {"op": "columns", "columns": "Data!A:F", "width": 20},
        {"op": "columns", "columns": "Data!H:XFD", "hidden": true},
    ]));
    let book = crate::sheets::read(&bytes, "b.xlsx").unwrap();
    let metrics = Metrics::new(&book, &book.sheets[0]);
    let width = |col: u32| metrics.x(col + 1) - metrics.x(col);
    assert_eq!(width(5), width(0));
    assert!(width(6) < width(5) && width(6) > 0.0);
    assert_eq!((width(7), width(MAX_COLS - 1)), (0.0, 0.0));
    assert_eq!(metrics.col_at(metrics.x(5) + 1.0), 5);
}

#[test]
fn ranges_are_bounded_and_wrong_ones_are_explained() {
    let bytes = made(json!([{"op": "set", "range": "Data!A1", "values": numbers(3, 3)}]));
    let draw = |sheet: Option<&str>, area: &str| {
        range(
            &bytes,
            "b.xlsx",
            sheet,
            Area::parse(area),
            PageSelection::ALL,
        )
    };
    assert_eq!(draw(None, "A:B").unwrap().pages[0].label, "Data!A1:B3");
    assert_eq!(
        draw(None, "A1:AZ900").unwrap().pages[0].label,
        "Data!A1:W43"
    );
    assert_eq!(
        draw(None, "Z:Z").err().unwrap(),
        "That part of the sheet is empty."
    );
    assert!(
        draw(Some("Dat"), "A1")
            .err()
            .unwrap()
            .contains("The sheets are \"Data\"")
    );
}

#[test]
fn charts_show_what_their_cells_have_now() {
    let bytes = made(json!([
        {"op": "set", "range": "Data!A1", "values": [["Kind", "Sales"], ["Tea", 4], ["Milk", 9]]},
        {"op": "add_chart", "sheet": "Data", "type": "column", "title": "Drinks", "labels": true,
         "categories": "Data!A2:A3", "series": [{"name": "Data!B1", "values": "Data!B2:B3"}], "at": "D1"},
        {"op": "set", "range": "Data!B3", "value": 77},
    ]));
    let all = range(&bytes, "b.xlsx", None, None, PageSelection::ALL).unwrap();
    let text = all.pages[0].page.text();
    assert!(text.contains("Drinks") && text.contains("Milk"));
    assert_eq!(text.matches("77").count(), 2, "{text}");
}

#[test]
fn an_empty_workbook_still_has_a_page() {
    let all = drawn(&blank_xlsx(&["One".to_owned()]).unwrap());
    assert_eq!((all.pages.len(), all.total), (1, 1));
}

#[test]
fn a_sheet_drawn_in_pieces_has_no_seams() {
    let bytes = made(json!([
        {"op": "set", "range": "Data!A1", "values": numbers(30, 8)},
        {"op": "set", "range": "Data!A3", "value": "A text that is much longer than its own column and runs on"},
        {"op": "clear", "range": "Data!B3:H3"},
        {"op": "format", "range": "Data!B5:C9", "fill": "#FFCC00", "borders": {"all": "thin"}},
    ]));
    let book = std::sync::Arc::new(crate::sheets::read(&bytes, "book.xlsx").unwrap());
    let mut canvas = SheetCanvas::new(book, bytes.into(), 0);
    let whole = canvas.draw((0.0, 0.0), (300.0, 200.0), 2.0).unwrap();
    for (x, y) in [(0, 0), (150, 0), (0, 100), (150, 100)] {
        let piece = canvas
            .draw((f64::from(x), f64::from(y)), (150.0, 100.0), 2.0)
            .unwrap();
        let (mut rows, mut columns) = (
            vec![0; piece.height as usize],
            vec![0; piece.width as usize],
        );
        for row in 0..piece.height {
            for column in 0..piece.width {
                let color = |page: &crate::render::RasterPage, x: u32, y: u32| {
                    let at = ((y * page.width + x) * 4) as usize;
                    page.rgba[at..at + 3].to_vec()
                };
                let own = color(&piece, column, row);
                let all = color(&whole, x * 2 + column, y * 2 + row);
                let differs = own.iter().zip(&all).map(|(a, b)| a.abs_diff(*b)).max();
                let differs = u32::from(differs.unwrap());
                // The edges of letters come out slightly different where a piece ends.
                assert!(differs <= 96, "{differs} at {column}, {row} of {x}, {y}");
                rows[row as usize] += differs;
                columns[column as usize] += differs;
            }
        }
        // A seam is a whole line that differs.
        let worst_row = rows.iter().max().unwrap() / piece.width;
        let worst_column = columns.iter().max().unwrap() / piece.height;
        assert!(
            worst_row.max(worst_column) < 8,
            "{x}, {y}: {worst_row}, {worst_column}"
        );
    }
}
