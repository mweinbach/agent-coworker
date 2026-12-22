//! Where the rows and columns of a sheet in an .xls are, for things that lie over the cells.

use super::records::Record;
use crate::sheets::model::chars_to_points;
use crate::sheets::older::bytes::Bytes;

/// English Metric Units, 12,700 of them in a point.
const POINT: f64 = 12_700.0;
const PIXEL: f64 = 9_525.0;
const COLS: usize = 256;
const ROWS: usize = 65_536;

#[derive(Default)]
pub struct Sizes {
    columns: Vec<(u16, u16, f64)>,
    rows: Vec<(u16, f64)>,
    usual_width: Option<f64>,
    usual_height: Option<f64>,
}

impl Sizes {
    pub fn read(&mut self, record: Record<'_>) -> Option<()> {
        let mut b = record.bytes();
        match record.kind {
            0x7D => {
                let (first, last, width) = (b.u16()?, b.u16()?, b.u16()?);
                b.skip(2)?;
                let is_hidden = b.u16()? & 1 != 0;
                let width = if is_hidden { 0.0 } else { width_of(width) };
                self.columns.push((first, last, width));
            }
            0x55 => {
                let chars = b.u16()?;
                self.usual_width
                    .get_or_insert(width_of(chars.min(255) * 256 + 183));
            }
            0x99 => self.usual_width = Some(width_of(b.u16()?)),
            0x208 => {
                let row = b.u16()?;
                b.skip(4)?;
                let height = b.u16()?;
                b.skip(4)?;
                let is_hidden = b.u16()? >> 5 & 1 != 0;
                let height = if is_hidden { 0 } else { height & 0x7FFF };
                self.rows.push((row, f64::from(height) / 20.0 * POINT));
            }
            0x225 => {
                b.skip(2)?;
                self.usual_height = Some(f64::from(b.u16()? & 0x7FFF) / 20.0 * POINT);
            }
            _ => return None,
        }
        Some(())
    }

    pub fn grid(&self) -> Grid {
        let mut widths = vec![self.usual_width.unwrap_or(width_of(2_231)); COLS];
        for (first, last, width) in self.columns.iter().take(COLS) {
            let last = usize::from(*last).min(COLS - 1);
            if let Some(own) = widths.get_mut(usize::from(*first)..=last) {
                own.fill(*width);
            }
        }
        let mut heights = vec![self.usual_height.unwrap_or(12.75 * POINT); ROWS];
        for (row, height) in &self.rows {
            heights[usize::from(*row)] = *height;
        }
        Grid {
            x: edges(&widths),
            y: edges(&heights),
        }
    }
}

fn width_of(raw: u16) -> f64 {
    f64::from(chars_to_points(f64::from(raw) / 256.0)) * POINT
}

fn edges(sizes: &[f64]) -> Vec<f64> {
    let mut at = 0.0;
    std::iter::once(0.0)
        .chain(sizes.iter().map(|size| {
            at += size;
            at
        }))
        .collect()
}

/// The left edges of all columns and the tops of all rows, and where the last ones end.
pub struct Grid {
    x: Vec<f64>,
    y: Vec<f64>,
}

/// A corner: the column and row, and how far it is into them.
#[derive(Debug, Clone, Copy)]
pub struct Corner {
    pub col: usize,
    pub row: usize,
    pub dx: f64,
    pub dy: f64,
}

impl Grid {
    /// The two corners of a shape. The file has them in shares of the row and the column.
    pub fn corners(&self, anchor: &[u8]) -> Option<[Corner; 2]> {
        let mut b = Bytes(anchor);
        b.skip(2)?;
        let mut corner = || {
            let (col, dx, row, dy) = (b.len16()?, b.u16()?, b.len16()?, b.u16()?);
            let (col, row) = (col.min(COLS - 1), row.min(ROWS - 1));
            let share = |v: u16, whole: f64| (f64::from(v) / whole).min(1.0);
            Some(Corner {
                col,
                row,
                dx: share(dx, 1_024.0) * (self.x[col + 1] - self.x[col]),
                dy: share(dy, 256.0) * (self.y[row + 1] - self.y[row]),
            })
        };
        Some([corner()?, corner()?])
    }

    pub fn point(&self, corner: Corner) -> (f64, f64) {
        (
            self.x[corner.col] + corner.dx,
            self.y[corner.row] + corner.dy,
        )
    }
}

impl Corner {
    pub fn to_xml(self, name: &str) -> String {
        format!(
            "<xdr:{name}><xdr:col>{}</xdr:col><xdr:colOff>{:.0}</xdr:colOff><xdr:row>{}</xdr:row><xdr:rowOff>{:.0}</xdr:rowOff></xdr:{name}>",
            self.col, self.dx, self.row, self.dy
        )
    }

    /// The column, the row, and the pixels into them, in the order that boxes of notes have.
    pub fn pixels(self) -> [u32; 4] {
        [
            self.col as u32,
            (self.dx / PIXEL).round() as u32,
            self.row as u32,
            (self.dy / PIXEL).round() as u32,
        ]
    }
}
