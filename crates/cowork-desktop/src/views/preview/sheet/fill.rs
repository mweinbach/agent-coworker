//! Continues chosen cells into the ones next to them.

use cowork_office::sheets::edit::full_name;
use cowork_office::sheets::model::{Area, Sheet, Value, Workbook};
use cowork_office::sheets::numfmt::NumberFormat;
use serde_json::{Value as Json, json};

/// Cells that one series may fill.
const MAX_SERIES: u32 = 200_000;

/// How much each cell adds to the one before, when the cells count up or down evenly. One date alone
/// goes on day by day.
fn series(book: &Workbook, sheet: &Sheet, cells: &[(u32, u32)]) -> Option<(f64, f64)> {
    let mut numbers = Vec::new();
    let mut is_date = false;
    for &(row, col) in cells {
        let cell = sheet.cell(row, col).filter(|c| c.formula.is_none())?;
        let Value::Number(number) = cell.value else {
            return None;
        };
        is_date = NumberFormat::cached(&book.style(cell.style).number_format).is_date();
        numbers.push(number);
    }
    let (first, last) = (*numbers.first()?, *numbers.last()?);
    if numbers.len() == 1 {
        return (is_date && first.fract() == 0.0).then_some((first, 1.0));
    }
    let step = (last - first) / (numbers.len() - 1) as f64;
    let is_even = numbers
        .iter()
        .enumerate()
        .all(|(i, n)| (first + step * i as f64 - n).abs() <= step.abs().max(1.0) * 1e-9);
    is_even.then_some((first, step))
}

/// The operations that fill `all` from the cells in `from`, which lie at one of its ends.
pub(super) fn fill(
    book: &Workbook,
    sheet: &Sheet,
    from: Area,
    all: Area,
    is_text_file: bool,
) -> Vec<Json> {
    let is_down = all.rows() > from.rows();
    let new = Area {
        top: if is_down && all.top == from.top {
            from.bottom + 1
        } else {
            all.top
        },
        bottom: if is_down && all.bottom == from.bottom {
            from.top - 1
        } else {
            all.bottom
        },
        left: if !is_down && all.left == from.left {
            from.right + 1
        } else {
            all.left
        },
        right: if !is_down && all.right == from.right {
            from.left - 1
        } else {
            all.right
        },
    };
    let copy = |from: Area, to: Area| {
        json!({
            "op": "copy",
            "from": full_name(&sheet.name, from),
            "to": full_name(&sheet.name, to),
            "what": if is_text_file { "values" } else { "all" },
        })
    };
    let mut ops = Vec::new();
    let mut rest = new;
    // Going up or left, the first cells take the end of the pattern.
    if is_down && new.bottom < from.top && !new.rows().is_multiple_of(from.rows()) {
        let part = new.rows() % from.rows();
        let source = Area {
            top: from.bottom + 1 - part,
            ..from
        };
        ops.push(copy(
            source,
            Area {
                bottom: new.top + part - 1,
                ..new
            },
        ));
        rest.top += part;
    } else if !is_down && new.right < from.left && !new.cols().is_multiple_of(from.cols()) {
        let part = new.cols() % from.cols();
        let source = Area {
            left: from.right + 1 - part,
            ..from
        };
        ops.push(copy(
            source,
            Area {
                right: new.left + part - 1,
                ..new
            },
        ));
        rest.left += part;
    }
    // Going down or right, the last cells take the start of it.
    let mut last = None;
    if is_down && new.top > from.bottom && !new.rows().is_multiple_of(from.rows()) {
        let part = rest.rows() % from.rows();
        let source = Area {
            bottom: from.top + part - 1,
            ..from
        };
        let top = rest.bottom + 1 - part;
        last = Some(copy(source, Area { top, ..rest }));
        rest.bottom = top - 1;
    } else if !is_down && new.left > from.right && !new.cols().is_multiple_of(from.cols()) {
        let part = rest.cols() % from.cols();
        let source = Area {
            right: from.left + part - 1,
            ..from
        };
        let left = rest.right + 1 - part;
        last = Some(copy(source, Area { left, ..rest }));
        rest.right = left - 1;
    }
    if rest.top <= rest.bottom && rest.left <= rest.right {
        ops.push(copy(from, rest));
    }
    ops.extend(last);
    let (length, lines) = if is_down {
        (new.rows(), from.left..=from.right)
    } else {
        (new.cols(), from.top..=from.bottom)
    };
    if length > MAX_SERIES {
        return ops;
    }
    for line in lines {
        let source: Vec<(u32, u32)> = if is_down {
            (from.top..=from.bottom).map(|r| (r, line)).collect()
        } else {
            (from.left..=from.right).map(|c| (line, c)).collect()
        };
        let Some((first, step)) = series(book, sheet, &source) else {
            continue;
        };
        let start = if is_down {
            f64::from(new.top) - f64::from(from.top)
        } else {
            f64::from(new.left) - f64::from(from.left)
        };
        let values = (0..length).map(|i| {
            // Fifteen digits, so that 0.1 steps do not end in 0.30000000000000004.
            let value = first + step * (start + f64::from(i));
            json!(format!("{value:.14e}").parse::<f64>().unwrap_or(value))
        });
        let (area, values) = if is_down {
            let area = Area {
                left: line,
                right: line,
                ..new
            };
            (area, values.map(|v| json!([v])).collect::<Vec<_>>())
        } else {
            let area = Area {
                top: line,
                bottom: line,
                ..new
            };
            (area, vec![Json::Array(values.collect())])
        };
        ops.push(json!({"op": "set", "range": full_name(&sheet.name, area), "values": values}));
    }
    ops
}

#[cfg(test)]
mod tests {
    use super::*;
    use cowork_office::sheets::{convert::edit_file, edit::parse_ops, read, write::blank_xlsx};

    fn filled(values: Json, from: &str, all: &str) -> Vec<String> {
        filled_in(values, from, all, all)
    }

    /// What `shown` has after a fill.
    fn filled_in(values: Json, from: &str, all: &str, shown: &str) -> Vec<String> {
        let blank = blank_xlsx(&["Data".to_owned()]).unwrap();
        let set = json!([{"op": "set", "range": "Data!B3", "values": values}]);
        let edit = |bytes: &[u8], ops: &Json| {
            edit_file(bytes, "a.xlsx", "a.xlsx", &parse_ops(ops).unwrap(), None)
                .unwrap()
                .bytes
        };
        let bytes = edit(&blank, &set);
        let book = read(&bytes, "a.xlsx").unwrap();
        let (from, all) = (Area::parse(from).unwrap(), Area::parse(all).unwrap());
        let ops = Json::Array(fill(&book, &book.sheets[0], from, all, false));
        let book = read(&edit(&bytes, &ops), "a.xlsx").unwrap();
        let all = Area::parse(shown).unwrap();
        let cells =
            (all.top..=all.bottom).flat_map(|r| (all.left..=all.right).map(move |c| (r, c)));
        cells
            .map(|(r, c)| {
                book.sheets[0]
                    .cell(r, c)
                    .map_or(String::new(), |c| book.input(c))
            })
            .collect()
    }

    #[test]
    fn a_pattern_stops_where_the_drag_does() {
        let values = json!([["a"], ["b"], [null], ["keep"]]);
        assert_eq!(
            filled_in(values, "B3:B4", "B3:B5", "B3:B6"),
            ["a", "b", "a", "keep"]
        );
        let values = json!([["a", "b", null, null, null, "keep"]]);
        assert_eq!(
            filled_in(values, "B3:C3", "B3:F3", "B3:G3"),
            ["a", "b", "a", "b", "a", "keep"]
        );
    }

    #[test]
    fn numbers_and_dates_go_on_and_everything_else_repeats() {
        assert_eq!(
            filled(json!([[1], [1.1]]), "B3:B4", "B3:B6"),
            ["1", "1.1", "1.2", "1.3"]
        );
        assert_eq!(
            filled(json!([[5], [7]]), "B3:B4", "B1:B4"),
            ["1", "3", "5", "7"]
        );
        assert_eq!(filled(json!([[4]]), "B3", "B3:B5"), ["4", "4", "4"]);
        assert_eq!(
            filled(json!([["a"], ["b"]]), "B3:B4", "B2:B4"),
            ["b", "a", "b"]
        );
        assert_eq!(
            filled(json!([["2026-01-31"]]), "B3", "B3:D3"),
            ["2026-01-31", "2026-02-01", "2026-02-02"]
        );
        assert_eq!(
            filled(json!([["=A3+1", "x"]]), "B3:C3", "B3:C4"),
            ["=A3+1", "x", "=A4+1", "x"]
        );
    }
}
