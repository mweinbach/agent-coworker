//! How a sheet is split into panes.

use crate::sheets::model::cell_name;
use crate::sheets::xml::Element;

pub fn pane_name(number: u32) -> Option<&'static str> {
    ["bottomRight", "topRight", "bottomLeft", "topLeft"]
        .get(number as usize)
        .copied()
}

pub struct Pane {
    /// Columns and rows when the panes are frozen, and else twentieths of a point.
    pub split: (f64, f64),
    /// The first row and column of the lower and the right pane.
    pub first: (u32, u32),
    pub active: u16,
    pub is_frozen: bool,
}

impl Pane {
    pub fn element(&self) -> Element {
        let mut e = Element::new("pane");
        for (name, split) in [("xSplit", self.split.0), ("ySplit", self.split.1)] {
            if split.is_finite() && split > 0.0 {
                e.set_attr(name, &split.to_string());
            }
        }
        e.set_attr("topLeftCell", &cell_name(self.first.0, self.first.1));
        if let Some(name) = pane_name(self.active.into()).filter(|n| *n != "topLeft") {
            e.set_attr("activePane", name);
        }
        if self.is_frozen {
            e.set_attr("state", "frozen");
        }
        e
    }
}
