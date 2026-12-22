//! Which cells a chart shows, read from a block of cells with its labels and names.

use super::charts::{Chart, PlotKind};
use super::edit::{full_name, split_range};
use super::model::{Area, Sheet, Value, Workbook};
use super::numfmt::NumberFormat;

/// The parts of a block of cells that a chart shows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChartData {
    pub categories: Option<Area>,
    /// The cell with the name of each series, and its values.
    pub series: Vec<(Option<Area>, Area)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Content {
    Empty,
    Text,
    Date,
    Number,
}

fn content(book: &Workbook, sheet: &Sheet, (row, col): (u32, u32)) -> Content {
    let Some(cell) = sheet.cell(row, col) else {
        return Content::Empty;
    };
    match &cell.value {
        Value::Text(text) if text.trim().is_empty() => Content::Empty,
        Value::Text(_) => Content::Text,
        Value::Number(_) => {
            let code = &book.style(cell.style).number_format;
            if NumberFormat::cached(code).is_date() {
                Content::Date
            } else {
                Content::Number
            }
        }
        value if value.is_empty() => Content::Empty,
        _ => Content::Number,
    }
}

/// Splits `Data!A1:B7, D1:D7` at its commas. Parts without a sheet are on the one before.
pub fn parts(ranges: &str) -> Vec<&str> {
    let mut is_quoted = false;
    let parts = ranges.split(move |c| {
        is_quoted ^= c == '\'';
        c == ',' && !is_quoted
    });
    parts.map(str::trim).filter(|p| !p.is_empty()).collect()
}

/// The filled cells around one cell.
pub fn block_around(sheet: &Sheet, (row, col): (u32, u32)) -> Area {
    let mut area = Area::cell(row, col);
    let Some(used) = sheet.used_area() else {
        return area;
    };
    let is_filled = |r: u32, c: u32| sheet.cell(r, c).is_some_and(|c| !c.value.is_empty());
    loop {
        // One step out on every side, as long as something is there.
        let wide = Area {
            top: area.top.saturating_sub(1),
            left: area.left.saturating_sub(1),
            bottom: (area.bottom + 1).min(used.bottom.max(area.bottom)),
            right: (area.right + 1).min(used.right.max(area.right)),
        };
        let row_has = |r: u32| (wide.left..=wide.right).any(|c| is_filled(r, c));
        let col_has = |c: u32| (wide.top..=wide.bottom).any(|r| is_filled(r, c));
        let next = Area {
            top: if row_has(wide.top) {
                wide.top
            } else {
                area.top
            },
            left: if col_has(wide.left) {
                wide.left
            } else {
                area.left
            },
            bottom: if row_has(wide.bottom) {
                wide.bottom
            } else {
                area.bottom
            },
            right: if col_has(wide.right) {
                wide.right
            } else {
                area.right
            },
        };
        if next == area {
            return area;
        }
        area = next;
    }
}

/// Finds the labels, names, and values in blocks of cells that lie side by side or one below the
/// other. As in Excel, the longer side runs along the chart.
pub fn read_block(
    book: &Workbook,
    sheet: usize,
    blocks: &[Area],
    is_scatter: bool,
) -> Result<ChartData, String> {
    read_block_by(book, sheet, blocks, is_scatter, None)
}

/// The same, where "in_columns" says whether each series is a column when that is known.
pub fn read_block_by(
    book: &Workbook,
    sheet: usize,
    blocks: &[Area],
    is_scatter: bool,
    in_columns: Option<bool>,
) -> Result<ChartData, String> {
    let sheet = &book.sheets[sheet];
    let used = sheet.used_area().ok_or("The sheet is empty.")?;
    let mut areas = Vec::new();
    for area in blocks {
        areas.push(if area.is_all_rows() || area.is_all_cols() {
            area.intersect(used)
                .ok_or_else(|| format!("There is nothing in {area}."))?
        } else {
            *area
        });
    }
    let first = *areas.first().ok_or("Give the range of the data.")?;
    let is_down = if areas.len() == 1 {
        in_columns.unwrap_or(first.rows() >= first.cols())
    } else if areas
        .iter()
        .all(|a| (a.top, a.bottom) == (first.top, first.bottom))
    {
        true
    } else if areas
        .iter()
        .all(|a| (a.left, a.right) == (first.left, first.right))
    {
        false
    } else {
        return Err(
            "The parts of the range have to cover the same rows or the same columns.".into(),
        );
    };
    // A line is a column with the values of one series, or a row.
    let lines: Vec<u32> = areas
        .iter()
        .flat_map(|a| {
            if is_down {
                a.left..=a.right
            } else {
                a.top..=a.bottom
            }
        })
        .take(256)
        .collect();
    let (start, end) = if is_down {
        (first.top, first.bottom)
    } else {
        (first.left, first.right)
    };
    if end - start > 100_000 {
        return Err("The range is too long for a chart.".into());
    }
    let place = |line: u32, at: u32| if is_down { (at, line) } else { (line, at) };
    let look = |line: u32, at: u32| content(book, sheet, place(line, at));
    let rest = start + 1..=end;
    let is_corner_empty = lines.len() > 1 && look(lines[0], start) == Content::Empty;
    let has_labels = lines.len() > 1
        && (is_scatter
            || rest
                .clone()
                .any(|at| matches!(look(lines[0], at), Content::Text | Content::Date))
            || is_corner_empty && rest.clone().any(|at| look(lines[0], at) != Content::Empty)
            || rest.is_empty() && look(lines[0], start) == Content::Text);
    let values: Vec<u32> = lines[usize::from(has_labels)..]
        .iter()
        .copied()
        // An empty column between others is only space.
        .filter(|line| (start..=end).any(|at| look(*line, at) != Content::Empty))
        .collect();
    let has_names = !rest.is_empty() && {
        let is_name = |line: &u32| match look(*line, start) {
            Content::Text => true,
            Content::Date => look(*line, start + 1) == Content::Number,
            Content::Number => is_corner_empty && has_labels,
            Content::Empty => false,
        };
        values.iter().any(is_name)
            && values
                .iter()
                .all(|line| is_name(line) || look(*line, start) == Content::Empty)
    };
    let from = start + u32::from(has_names);
    let along = |line: u32| Area::new(place(line, from), place(line, end));
    if values.is_empty() {
        return Err("The range has no values for a chart.".into());
    }
    let name = |line: u32| {
        let (row, col) = place(line, start);
        let is_named = has_names && look(line, start) != Content::Empty;
        is_named.then(|| Area::cell(row, col))
    };
    Ok(ChartData {
        categories: has_labels.then(|| along(lines[0])),
        series: values.iter().map(|&l| (name(l), along(l))).collect(),
    })
}

/// The range that a chart was made from, when all it shows comes from one block.
pub fn range_of(book: &Workbook, own_sheet: &str, chart: &Chart) -> Option<String> {
    let (sheet, blocks) = find_blocks(book, chart, true)?;
    let mut texts: Vec<String> = blocks.iter().map(Area::to_string).collect();
    let name = &book.sheets[sheet].name;
    if name != own_sheet {
        texts[0] = full_name(name, blocks[0]);
    }
    Some(texts.join(", "))
}

/// The sheet and the blocks of cells that a chart shows, whichever way its series run.
pub fn blocks_of(book: &Workbook, chart: &Chart) -> Option<(usize, Vec<Area>)> {
    find_blocks(book, chart, false)
}

/// "by_shape" asks for blocks whose shape alone says which way the series run.
fn find_blocks(book: &Workbook, chart: &Chart, by_shape: bool) -> Option<(usize, Vec<Area>)> {
    let mut sheet = None;
    let mut read = |reference: &str| {
        let (name, address) = split_range(reference).ok()?;
        let index = book.sheet_index(&name?)?;
        let area = Area::parse(&address.replace('$', ""))?;
        (*sheet.get_or_insert(index) == index).then_some(area)
    };
    let mut data = ChartData::default();
    for series in chart.plots.iter().flat_map(|p| &p.series) {
        let categories = match &series.categories_ref {
            Some(reference) => Some(read(reference)?),
            None => None,
        };
        if data.series.is_empty() {
            data.categories = categories;
        } else if data.categories != categories {
            return None;
        }
        let name = match &series.name_ref {
            Some(reference) => Some(read(reference)?),
            None if series.name.is_empty() => None,
            None => return None,
        };
        data.series.push((name, read(series.values_ref.as_ref()?)?));
    }
    let is_scatter = chart
        .plots
        .iter()
        .any(|p| matches!(p.kind, PlotKind::Scatter(_)));
    let sheet = sheet?;
    // With one value for each series, only trying tells which way they run.
    [true, false].into_iter().find_map(|is_down| {
        let has_names = data.series.iter().any(|s| s.0.is_some());
        let lines = data
            .categories
            .iter()
            .chain(data.series.iter().map(|s| &s.1));
        let mut blocks: Vec<Area> = Vec::new();
        for line in lines {
            let mut line = *line;
            if is_down && has_names {
                line.top = line.top.checked_sub(1)?;
            } else if has_names {
                line.left = line.left.checked_sub(1)?;
            }
            match blocks.last_mut() {
                Some(last)
                    if is_down
                        && (last.right + 1, last.top, last.bottom)
                            == (line.left, line.top, line.bottom)
                        || !is_down
                            && (last.bottom + 1, last.left, last.right)
                                == (line.top, line.left, line.right) =>
                {
                    *last = last.union(line);
                }
                _ => blocks.push(line),
            }
        }
        let in_columns = (!by_shape).then_some(is_down);
        let read = read_block_by(book, sheet, &blocks, is_scatter, in_columns).ok()?;
        (read == data).then_some((sheet, blocks))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn book(rows: &[&[&str]]) -> Workbook {
        let mut book = Workbook::new(crate::sheets::model::FileKind::Xlsx);
        book.sheets.push(Sheet {
            name: "Data".into(),
            ..Sheet::default()
        });
        for (r, row) in rows.iter().enumerate() {
            for (c, text) in row.iter().enumerate().filter(|c| !c.1.is_empty()) {
                let value = text
                    .parse()
                    .map_or_else(|_| Value::text(*text), Value::Number);
                book.sheets[0].cell_mut(r as u32, c as u32).value = value;
            }
        }
        book
    }

    fn read(rows: &[&[&str]], ranges: &str, is_scatter: bool) -> String {
        let areas: Vec<Area> = parts(ranges)
            .into_iter()
            .map(|p| Area::parse(p).unwrap())
            .collect();
        match read_block(&book(rows), 0, &areas, is_scatter) {
            Err(message) => message,
            Ok(data) => {
                let labels = data.categories.map_or("-".into(), |c| c.to_string());
                let series = data.series.iter().map(|(name, values)| {
                    let name = name.map_or("-".into(), |n| n.to_string());
                    format!("{name}={values}")
                });
                let series: Vec<String> = series.collect();
                format!("{labels}; {}", series.join(", "))
            }
        }
    }

    #[test]
    fn labels_names_and_values_are_told_apart() {
        let plan: &[&[&str]] = &[
            &["Month", "Plan", "", "Actual"],
            &["Jan", "5", "", "6"],
            &["Feb", "7", "", "4"],
        ];
        assert_eq!(read(plan, "A1:B3", false), "A2:A3; B1=B2:B3");
        assert_eq!(read(plan, "A1:D3", false), "B1:D1; A2=B2:D2, A3=B3:D3");
        assert_eq!(read(plan, "A1:A3, D1:D3", false), "A2:A3; D1=D2:D3");
        assert_eq!(read(plan, "A:D", false), "B1:D1; A2=B2:D2, A3=B3:D3");
        assert_eq!(read(plan, "B2:B3", false), "-; -=B2:B3");
        assert_eq!(
            read(plan, "A1:B2, D1:D3", false),
            "The parts of the range have to cover the same rows or the same columns."
        );
        assert_eq!(
            read(plan, "F1:G9", false),
            "The range has no values for a chart."
        );
        // Numbers name the series when the corner is empty, and are values otherwise.
        let years: &[&[&str]] = &[
            &["", "2025", "2026"],
            &["a", "1", "2"],
            &["b", "3", "4"],
            &["c", "5", "6"],
        ];
        assert_eq!(read(years, "A1:C4", false), "A2:A4; B1=B2:B4, C1=C2:C4");
        assert_eq!(read(years, "B1:C4", false), "-; -=B1:B4, -=C1:C4");
        assert_eq!(read(years, "B1:C4", true), "B1:B4; -=C1:C4");
    }

    #[test]
    fn the_block_around_a_cell_ends_at_empty_rows_and_columns() {
        let book = book(&[
            &["a", "b", "", "x"],
            &["1", "", "", ""],
            &["", "2", "", ""],
            &["", "", "", ""],
            &["z", "", "", ""],
        ]);
        let around = |row, col| block_around(&book.sheets[0], (row, col)).to_string();
        assert_eq!(around(0, 0), "A1:B3");
        assert_eq!(around(2, 1), "A1:B3");
        assert_eq!(around(4, 0), "A5");
        assert_eq!(around(9, 9), "J10");
    }
}
