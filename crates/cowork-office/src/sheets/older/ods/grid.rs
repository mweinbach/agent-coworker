//! Where the rows and columns of a sheet are, for things that lie over the cells.

use crate::sheets::model::{MAX_COLS, MAX_ROWS};
use crate::sheets::older::corners::{Corner, POINT};

/// Rows or columns that have the same size, from the first one on.
#[derive(Default)]
struct Sizes {
    /// The first of each run, where it starts, and the size of each one in it.
    runs: Vec<(u32, f64, f64)>,
    next: u32,
    end: f64,
}

impl Sizes {
    fn add(&mut self, count: u32, size: f64) {
        self.runs.push((self.next, self.end, size));
        self.next += count;
        self.end += f64::from(count) * size;
    }

    /// Where one starts. Those after the last run have the usual size.
    fn start(&self, index: u32, usual: f64) -> f64 {
        if index >= self.next {
            return self.end + f64::from(index - self.next) * usual;
        }
        let run = self
            .runs
            .partition_point(|r| r.0 <= index)
            .saturating_sub(1);
        let (first, start, size) = self.runs[run];
        start + f64::from(index - first) * size
    }

    /// The one that is at a place, and how far the place is into it.
    fn at(&self, place: f64, usual: f64, limit: u32) -> (usize, f64) {
        let place = place.max(0.0);
        let (first, start, size, last) = if place >= self.end || self.runs.is_empty() {
            (self.next, self.end, usual, limit - 1)
        } else {
            let run = self.runs.partition_point(|r| r.1 <= place).max(1) - 1;
            let (first, start, size) = self.runs[run];
            let last = self.runs.get(run + 1).map_or(self.next, |r| r.0) - 1;
            (first, start, size, last)
        };
        if size <= 0.0 {
            return (first.min(limit - 1) as usize, 0.0);
        }
        let index = first + ((place - start) / size).min(f64::from(MAX_ROWS)) as u32;
        let index = index.min(last).min(limit - 1);
        let into = place - start - f64::from(index.saturating_sub(first)) * size;
        (index as usize, into.clamp(0.0, size))
    }
}

/// The sizes of the rows and columns, in English Metric Units.
#[derive(Default)]
pub struct Grid {
    columns: Sizes,
    rows: Sizes,
}

const USUAL_WIDTH: f64 = 64.0 * POINT;
const USUAL_HEIGHT: f64 = 12.8 * POINT;

impl Grid {
    /// Adds columns of the same width in points.
    pub fn add_columns(&mut self, count: u32, width: Option<f64>) {
        self.columns
            .add(count, width.map_or(USUAL_WIDTH, |w| w * POINT));
    }

    pub fn add_rows(&mut self, count: u32, height: Option<f64>) {
        self.rows
            .add(count, height.map_or(USUAL_HEIGHT, |h| h * POINT));
    }

    pub fn corner(&self, x: f64, y: f64) -> Corner {
        let (col, dx) = self.columns.at(x, USUAL_WIDTH, MAX_COLS);
        let (row, dy) = self.rows.at(y, USUAL_HEIGHT, MAX_ROWS);
        Corner { col, row, dx, dy }
    }

    /// The upper left corner of a cell.
    pub fn origin(&self, row: u32, col: u32) -> (f64, f64) {
        (
            self.columns.start(col, USUAL_WIDTH),
            self.rows.start(row, USUAL_HEIGHT),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_are_found_among_the_cells() {
        let mut grid = Grid::default();
        grid.add_columns(2, Some(50.0));
        grid.add_columns(1, Some(0.0));
        grid.add_columns(1, Some(100.0));
        grid.add_rows(10, Some(10.0));
        assert_eq!(grid.origin(3, 1), (50.0 * POINT, 30.0 * POINT));
        assert_eq!(grid.origin(0, 4).0, 200.0 * POINT);
        let corner = grid.corner(150.0 * POINT, 25.0 * POINT);
        assert_eq!((corner.col, corner.row), (3, 2));
        assert_eq!((corner.dx, corner.dy), (50.0 * POINT, 5.0 * POINT));
        // Behind the columns that the file has.
        let corner = grid.corner(200.0 * POINT + USUAL_WIDTH * 1.5, 1e18);
        assert_eq!((corner.col, corner.row), (5, MAX_ROWS as usize - 1));
        assert_eq!(Grid::default().corner(0.0, 0.0).col, 0);
    }
}
