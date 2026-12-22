//! The corners of things that lie over the cells, by the row and the column they are in.

/// English Metric Units, 12,700 of them in a point.
pub const POINT: f64 = 12_700.0;
const PIXEL: f64 = 9_525.0;

/// A corner: the column and row, and how far it is into them.
#[derive(Debug, Clone, Copy)]
pub struct Corner {
    pub col: usize,
    pub row: usize,
    pub dx: f64,
    pub dy: f64,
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
