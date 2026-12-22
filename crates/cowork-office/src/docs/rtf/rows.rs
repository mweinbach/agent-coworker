//! Table rows.

use super::super::wml::{Border, Cell, FloatingTable, Paint, Row};
use super::looks::{Shading, apply_border};

const MAX_CELLS: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Side {
    Top,
    Left,
    Bottom,
    Right,
    InsideH,
    InsideV,
}

/// What a row and its cells say, from `trowd` on. It holds until the next one.
#[derive(Debug, Clone, Default)]
pub struct NewRow {
    row: Row,
    gap: i32,
    /// Where each cell ends.
    ends: Vec<i32>,
    cell: Cell,
    shading: Shading,
    /// The border that the next words are about: of the cell or of the table.
    border: Option<(bool, Side)>,
    float: Option<FloatingTable>,
    /// Each side says in a word of its own whether its padding counts.
    padding: [Option<i32>; 4],
    width: (i32, i32),
}

/// The side that the end of a word names.
fn side(word: &str, start: &str) -> Option<usize> {
    let sides = ["t", "l", "b", "r"];
    let rest = word.strip_prefix(start)?;
    sides.iter().position(|s| *s == rest)
}

impl NewRow {
    fn float(&mut self) -> &mut FloatingTable {
        self.float.get_or_insert(FloatingTable {
            horizontal: "text",
            vertical: "text",
            ..FloatingTable::default()
        })
    }

    fn border_word(&mut self, word: &str, number: i32, color: Paint) -> bool {
        let of_cell = word.strip_prefix("clbrdr");
        if let Some(rest) = of_cell.or_else(|| word.strip_prefix("trbrdr")) {
            let side = match rest {
                "t" => Side::Top,
                "l" => Side::Left,
                "b" => Side::Bottom,
                "r" => Side::Right,
                "h" => Side::InsideH,
                "v" => Side::InsideV,
                _ => return false,
            };
            self.border = Some((of_cell.is_some(), side));
            return true;
        }
        let Some((is_cell, side)) = self.border else {
            return false;
        };
        let edges = match is_cell {
            true => &mut self.cell.borders,
            false => &mut self.row.table.borders,
        };
        let edge: &mut Option<Border> = match side {
            Side::Top => &mut edges.top,
            Side::Left => &mut edges.left,
            Side::Bottom => &mut edges.bottom,
            Side::Right => &mut edges.right,
            Side::InsideH => &mut edges.inside_h,
            Side::InsideV => &mut edges.inside_v,
        };
        apply_border(&mut [edge], word, number, color)
    }

    fn cell_word(&mut self, word: &str, number: i32, color: Paint) -> bool {
        let cell = &mut self.cell;
        match word {
            "clmgf" => cell.merged_left = false,
            "clmrg" => cell.merged_left = true,
            "clvmgf" => cell.merged_down = Some(true),
            "clvmrg" => cell.merged_down = Some(false),
            "clcbpat" | "clcfpat" | "clshdng" => {
                match word {
                    "clcbpat" => self.shading.back = color,
                    "clcfpat" => self.shading.front = color,
                    _ => self.shading.share = number,
                }
                cell.shade = self.shading.shade();
            }
            "clvertalt" => cell.align = None,
            "clvertalc" => cell.align = Some("center"),
            "clvertalb" => cell.align = Some("bottom"),
            "cltxtbrl" => cell.flow = Some("tbRl"),
            "cltxbtlr" => cell.flow = Some("btLr"),
            "cltxlrtbv" => cell.flow = Some("lrTbV"),
            "cltxtbrlv" => cell.flow = Some("tbRlV"),
            "clNoWrap" => cell.no_wrap = true,
            "cellx" => {
                let cell = std::mem::take(cell);
                self.shading = Shading::default();
                self.border = None;
                if self.ends.len() < MAX_CELLS {
                    self.row.cells.push(cell);
                    self.ends.push(number);
                }
            }
            _ => {
                let Some(side) = side(word, "clpad") else {
                    return false;
                };
                cell.margins[side] = Some(number);
            }
        }
        true
    }

    fn table_word(&mut self, word: &str, number: i32) -> bool {
        let row = &mut self.row;
        match word {
            "trleft" => row.left = number,
            "trgaph" => self.gap = number.clamp(0, 5000),
            "trhdr" => row.header = true,
            "trkeep" => row.cant_split = true,
            "trrh" => {
                row.height = (number != 0).then_some((number.saturating_abs(), number < 0));
            }
            "trqc" => row.table.align = Some("center"),
            "trqr" => row.table.align = Some("right"),
            "trql" => row.table.align = None,
            "rtlrow" => row.table.rtl = true,
            "ltrrow" => row.table.rtl = false,
            "trautofit" => row.table.autofit = number != 0,
            "trftsWidth" => self.width.0 = number,
            "trwWidth" => self.width.1 = number,
            "tphmrg" => self.float().horizontal = "margin",
            "tphpg" => self.float().horizontal = "page",
            "tphcol" => self.float().horizontal = "text",
            "tpvmrg" => self.float().vertical = "margin",
            "tpvpg" => self.float().vertical = "page",
            "tpvpara" => self.float().vertical = "text",
            "tposx" | "tposnegx" => self.float().x = Some(Ok(number)),
            "tposy" | "tposnegy" => self.float().y = Some(Ok(number)),
            "tposxc" => self.float().x = Some(Err("center")),
            "tposxr" => self.float().x = Some(Err("right")),
            "tposxl" => self.float().x = Some(Err("left")),
            "tposyc" => self.float().y = Some(Err("center")),
            "tposyt" => self.float().y = Some(Err("top")),
            "tposyb" => self.float().y = Some(Err("bottom")),
            "tdfrmtxtTop" => self.float().distance[0] = number,
            "tdfrmtxtLeft" => self.float().distance[1] = number,
            "tdfrmtxtBottom" => self.float().distance[2] = number,
            "tdfrmtxtRight" => self.float().distance[3] = number,
            _ => {
                let Some(side) = side(word, "trpadd") else {
                    return false;
                };
                self.padding[side] = Some(number);
            }
        }
        true
    }

    /// Applies a control word. False when it says nothing about tables.
    pub fn apply(&mut self, word: &str, value: Option<i32>, color: &dyn Fn(i32) -> Paint) -> bool {
        let number = value.unwrap_or(0);
        if word == "trowd" {
            *self = Self::default();
            return true;
        }
        self.border_word(word, number, color(number))
            || self.cell_word(word, number, color(number))
            || self.table_word(word, number)
    }

    /// Whether the next words about borders belong to the row.
    pub fn leave_border(&mut self) {
        self.border = None;
    }

    pub fn row(&self, is_apple: bool) -> Row {
        let mut row = self.row.clone();
        if !is_apple {
            // Word has the words for the top and the left of cells the wrong way around.
            row.cells.iter_mut().for_each(|c| c.margins.swap(0, 1));
        }
        let mut start = row.left;
        for (cell, end) in row.cells.iter_mut().zip(&self.ends) {
            cell.width = end.saturating_sub(start);
            start = start.max(*end);
        }
        row.table.margins = self.padding;
        for side in [1, 3] {
            row.table.margins[side].get_or_insert(self.gap);
        }
        row.table.percent = (self.width.0 == 2 && self.width.1 > 0).then_some(self.width.1);
        let places = |f: &FloatingTable| f.x.is_some() || f.y.is_some();
        row.table.float = self.float.clone().filter(places);
        row
    }
}
