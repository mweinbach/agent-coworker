//! Finds the cells that show some text.

use std::ops::ControlFlow;
use std::sync::Arc;

use super::model::{Cell, Value, Workbook};
use super::rows::Block;
use crate::progress::Progress;

/// More matches than anyone goes through.
pub const MAX_FOUND: usize = 100_000;

/// Cells from the top down, each row from left to right.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    pub cells: Vec<(u32, u32)>,
    /// Whether there are more than [`MAX_FOUND`].
    pub is_cut: bool,
}

struct Pattern(String);

impl Pattern {
    fn is_in(&self, text: &str) -> bool {
        if text.is_ascii() && self.0.is_ascii() {
            let size = self.0.len();
            let mut parts = text.as_bytes().windows(size);
            return parts.any(|part| part.eq_ignore_ascii_case(self.0.as_bytes()));
        }
        text.to_lowercase().contains(&self.0)
    }

    fn fits(&self, book: &Workbook, cell: &Cell) -> bool {
        if cell.formula.as_ref().is_some_and(|f| self.is_in(f)) {
            return true;
        }
        match &cell.value {
            Value::Empty => false,
            Value::Text(text) if self.is_in(text) => true,
            _ => self.is_in(&book.shown(cell).text),
        }
    }
}

/// The cells of a sheet with this text in what they show or in their formula. Upper and lower case
/// are the same. A stopped search finds nothing.
pub fn find(book: &Workbook, sheet: usize, text: &str, progress: &Progress) -> Found {
    let Some(sheet) = book.sheets.get(sheet).filter(|_| !text.is_empty()) else {
        return Found::default();
    };
    let pattern = Pattern(text.to_lowercase());
    let in_block = |block: &Arc<Block>| {
        let mut cells = Vec::new();
        if progress.is_stopped() {
            return cells;
        }
        let rows = block.rows().iter();
        let all =
            rows.flat_map(|(row, data)| data.cells.iter().map(move |(c, cell)| (*row, *c, cell)));
        let _ = all
            .filter(|c| pattern.fits(book, c.2))
            .try_for_each(|(row, col, _)| {
                cells.push((row, col));
                match cells.len() > MAX_FOUND {
                    true => ControlFlow::Break(()),
                    false => ControlFlow::Continue(()),
                }
            });
        cells
    };
    let mut cells = crate::parallel::map(sheet.rows.blocks(), in_block).concat();
    if progress.is_stopped() {
        return Found::default();
    }
    let is_cut = cells.len() > MAX_FOUND;
    cells.truncate(MAX_FOUND);
    Found { cells, is_cut }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheets::read;

    #[test]
    fn finds_what_cells_show_in_any_case() {
        let mut csv = String::from("Name,Amount\nÄpfel,1.50\nplum JAM,20\n");
        csv.push_str(&"jam,7\n".repeat(MAX_FOUND));
        let book = read(csv.as_bytes(), "a.csv").unwrap();
        let find = |text: &str| find(&book, 0, text, &Progress::default());
        assert_eq!(find("äpf").cells, [(1, 0)]);
        assert_eq!(find("1.50").cells, [(1, 1)]);
        assert_eq!(find("M j").cells, [(2, 0)]);
        assert_eq!(find("").cells, []);
        let many = find("Jam");
        assert!(many.is_cut && many.cells.len() == MAX_FOUND);
        assert_eq!(many.cells[..2], [(2, 0), (3, 0)]);
        let stopped = Progress::default();
        stopped.stop();
        assert_eq!(super::find(&book, 0, "jam", &stopped), Found::default());
    }
}
