//! Moving through a sheet and choosing cells.

use cowork_office::sheets::layout::Metrics;
use cowork_office::sheets::model::{Area, MAX_COLS, MAX_ROWS, Sheet};

pub(super) type Cell = (u32, u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Way {
    Up,
    Down,
    Left,
    Right,
}

/// The cells from the first chosen one to the last, without cutting a merged cell in two.
pub(super) fn area(sheet: &Sheet, anchor: Cell, head: Cell) -> Area {
    let mut area = Area::new(anchor, head);
    loop {
        let grown = sheet
            .merges
            .iter()
            .filter(|m| m.intersect(area).is_some())
            .fold(area, |all, m| all.union(*m));
        if grown == area {
            return area;
        }
        area = grown;
    }
}

/// The cell that holds what is shown at a place, which for merged cells is the first of them.
pub(super) fn owner(sheet: &Sheet, (row, col): Cell) -> Cell {
    sheet
        .merge_at(row, col)
        .map_or((row, col), |m| (m.top, m.left))
}

fn is_hidden(metrics: &Metrics, way: Way, (row, col): Cell) -> bool {
    match way {
        Way::Up | Way::Down => metrics.y(row + 1) <= metrics.y(row),
        Way::Left | Way::Right => metrics.x(col + 1) <= metrics.x(col),
    }
}

/// Whether a value in this cell can be seen: its row and column are shown, and it does not lie
/// under a merged cell.
pub(super) fn is_seen(sheet: &Sheet, metrics: &Metrics, at: Cell) -> bool {
    !is_hidden(metrics, Way::Down, at)
        && !is_hidden(metrics, Way::Right, at)
        && owner(sheet, at) == at
}

fn next(way: Way, (row, col): Cell) -> Option<Cell> {
    match way {
        Way::Up => Some((row.checked_sub(1)?, col)),
        Way::Down => (row + 1 < MAX_ROWS).then_some((row + 1, col)),
        Way::Left => Some((row, col.checked_sub(1)?)),
        Way::Right => (col + 1 < MAX_COLS).then_some((row, col + 1)),
    }
}

/// The nearest visible cell in one direction, beyond the merged cell that `from` may lie in.
pub(super) fn step(sheet: &Sheet, metrics: &Metrics, from: Cell, way: Way) -> Cell {
    let own = sheet.merge_at(from.0, from.1);
    let mut at = from;
    while let Some(to) = next(way, at) {
        at = to;
        if !own.is_some_and(|m| m.contains(at.0, at.1)) && !is_hidden(metrics, way, at) {
            return at;
        }
    }
    from
}

/// The end of the filled cells in one direction, or the next filled cell after a gap.
pub(super) fn jump(sheet: &Sheet, metrics: &Metrics, from: Cell, way: Way) -> Cell {
    let is_filled = |(row, col): Cell| sheet.cell(row, col).is_some_and(|c| c.has_content());
    let used = sheet.used_area().unwrap_or_default();
    let is_beyond = |(row, col): Cell| match way {
        Way::Down => row > used.bottom,
        Way::Right => col > used.right,
        Way::Up | Way::Left => false,
    };
    let first = step(sheet, metrics, from, way);
    if first == from {
        return from;
    }
    let runs = is_filled(from) && is_filled(first);
    let mut at = first;
    while runs || !is_filled(at) {
        let to = step(sheet, metrics, at, way);
        if to == at || (runs && !is_filled(to)) {
            return at;
        }
        if is_beyond(to) {
            // Nothing follows, so the last row or column in use is as far as it goes.
            return if is_beyond(at) { first } else { at };
        }
        at = to;
    }
    at
}

/// Cells that Enter or Tab may pass by in one go. More than the rows of a sheet, so only an area
/// with next to nothing to be seen reaches it.
const MAX_PASSED: u64 = 3_000_000;

/// The next cell to be seen when Enter or Tab goes through a chosen area.
pub(super) fn cycle(
    sheet: &Sheet,
    metrics: &Metrics,
    area: Area,
    from: Cell,
    down: bool,
    back: bool,
) -> Cell {
    let (rows, cols) = (u64::from(area.rows()), u64::from(area.cols()));
    let (r, c) = (u64::from(from.0 - area.top), u64::from(from.1 - area.left));
    let (mut at, line) = if down {
        (c * rows + r, rows)
    } else {
        (r * cols + c, cols)
    };
    let all = rows * cols;
    for _ in 1..all.min(MAX_PASSED) {
        at = if back { at + all - 1 } else { at + 1 } % all;
        let (major, minor) = ((at / line) as u32, (at % line) as u32);
        let to = if down {
            (area.top + minor, area.left + major)
        } else {
            (area.top + major, area.left + minor)
        };
        if is_seen(sheet, metrics, to) {
            return to;
        }
    }
    from
}

#[cfg(test)]
mod tests {
    use super::*;
    use cowork_office::sheets::model::{FileKind, Value, Workbook};

    fn sheet(cells: &[&str]) -> (Workbook, Metrics) {
        let mut book = Workbook::new(FileKind::Xlsx);
        let mut sheet = Sheet::default();
        for cell in cells {
            let area = Area::parse(cell).unwrap();
            sheet.cell_mut(area.top, area.left).value = Value::Number(1.0);
        }
        book.sheets.push(sheet);
        let metrics = Metrics::new(&book, &book.sheets[0]);
        (book, metrics)
    }

    fn at(name: &str) -> Cell {
        let area = Area::parse(name).unwrap();
        (area.top, area.left)
    }

    #[test]
    fn jumps_stop_at_the_edges_of_filled_cells() {
        let (book, metrics) = sheet(&["A1", "A2", "A3", "A6", "C1"]);
        let go = |from: &str, way| jump(&book.sheets[0], &metrics, at(from), way);
        assert_eq!(go("A1", Way::Down), at("A3"));
        assert_eq!(go("A3", Way::Down), at("A6"));
        assert_eq!(go("A6", Way::Up), at("A3"));
        assert_eq!(go("A1", Way::Right), at("C1"));
        assert_eq!(go("C1", Way::Down), at("C6"));
        assert_eq!(go("A6", Way::Down), at("A7"));
        assert_eq!(go("B4", Way::Left), at("A4"));
    }

    #[test]
    fn merged_and_hidden_cells_are_passed_as_one() {
        let (mut book, _) = sheet(&["A1", "E5"]);
        book.sheets[0].merges.push(Area::parse("B2:C3").unwrap());
        book.sheets[0].rows.entry(3).or_default().hidden = true;
        let metrics = Metrics::new(&book, &book.sheets[0]);
        let sheet = &book.sheets[0];
        assert_eq!(step(sheet, &metrics, at("B2"), Way::Right), at("D2"));
        assert_eq!(step(sheet, &metrics, at("B2"), Way::Down), at("B5"));
        assert_eq!(owner(sheet, at("C3")), at("B2"));
        assert_eq!(area(sheet, at("A1"), at("B2")).to_string(), "A1:C3");
    }

    #[test]
    fn enter_and_tab_go_around_inside_an_area() {
        let (mut book, metrics) = sheet(&["A1"]);
        let area = Area::parse("B2:C3").unwrap();
        let go =
            |from: &str, down, back| cycle(&book.sheets[0], &metrics, area, at(from), down, back);
        assert_eq!(go("B3", true, false), at("C2"));
        assert_eq!(go("C2", false, false), at("B3"));
        assert_eq!(go("C3", false, false), at("B2"));
        assert_eq!(go("B2", true, true), at("C3"));

        // Covered and hidden cells are passed by.
        book.sheets[0].merges.push(Area::parse("A2:C2").unwrap());
        book.sheets[0].rows.entry(2).or_default().hidden = true;
        let metrics = Metrics::new(&book, &book.sheets[0]);
        let area = Area::parse("A1:C4").unwrap();
        let go =
            |from: &str, down, back| cycle(&book.sheets[0], &metrics, area, at(from), down, back);
        assert_eq!(go("A2", false, false), at("A4"));
        assert_eq!(go("B1", true, false), at("B4"));
        assert_eq!(go("A4", false, true), at("A2"));
        let hidden = Area::parse("A3:C3").unwrap();
        let stays = cycle(&book.sheets[0], &metrics, hidden, at("B3"), true, false);
        assert_eq!(stays, at("B3"));
    }
}
