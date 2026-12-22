//! How the sheets are shown: their frozen panes, their zoom, and the cell that is selected.

use std::collections::HashMap;

use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS, cell_name};
use crate::sheets::older::views::{Pane, pane_name};
use crate::sheets::xml::Element;

const MAX_ENTRIES: usize = 10_000;

/// The settings of one sheet, by name.
#[derive(Default, Clone)]
pub struct View(HashMap<String, String>);

#[derive(Default)]
pub struct Views {
    common: View,
    sheets: HashMap<String, View>,
    /// The place of the sheet that is in front.
    pub active: usize,
    active_name: Option<String>,
}

fn name(e: &Element) -> String {
    e.attr("config:name").unwrap_or_default()
}

fn items(e: &Element) -> View {
    let items = e.all("config-item").take(MAX_ENTRIES);
    View(items.map(|item| (name(item), item.text())).collect())
}

impl View {
    fn number(&self, name: &str) -> Option<f64> {
        let value: f64 = self.0.get(name)?.trim().parse().ok()?;
        value.is_finite().then_some(value)
    }

    fn index(&self, name: &str, limit: u32) -> u32 {
        self.number(name)
            .unwrap_or(0.0)
            .clamp(0.0, f64::from(limit - 1)) as u32
    }

    fn is_off(&self, name: &str) -> bool {
        self.0.get(name).is_some_and(|v| v == "false")
    }

    pub fn element(&self, is_from_right: bool, is_active: bool) -> Element {
        let mut e = Element::new("sheetView");
        for (setting, attribute) in [
            ("ShowFormulas", "showFormulas"),
            ("ShowGrid", "showGridLines"),
            ("HasColumnRowHeaders", "showRowColHeaders"),
            ("ShowZeroValues", "showZeros"),
        ] {
            if setting == "ShowFormulas" {
                if self.0.get(setting).is_some_and(|v| v == "true") {
                    e.set_attr(attribute, "1");
                }
            } else if self.is_off(setting) {
                e.set_attr(attribute, "0");
            }
        }
        if is_from_right {
            e.set_attr("rightToLeft", "1");
        }
        if is_active {
            e.set_attr("tabSelected", "1");
        }
        if self
            .0
            .get("ShowPageBreakPreview")
            .is_some_and(|v| v == "true")
        {
            e.set_attr("view", "pageBreakPreview");
        }
        let zoom = self.number("ZoomValue").unwrap_or(100.0);
        if zoom != 100.0 {
            let zoom = zoom.clamp(10.0, 400.0).round();
            e.set_attr("zoomScale", &zoom.to_string());
            e.set_attr("zoomScaleNormal", &zoom.to_string());
        }
        let left = self.index("PositionLeft", MAX_COLS);
        let right = self.index("PositionRight", MAX_COLS);
        let top = self.index("PositionTop", MAX_ROWS);
        let bottom = self.index("PositionBottom", MAX_ROWS);
        let split = |mode: &str, place: &str| {
            let mode = self.number(mode).unwrap_or(0.0);
            let place = self.number(place).unwrap_or(0.0).max(0.0);
            (mode, if mode > 0.0 { place } else { 0.0 })
        };
        let across = split("HorizontalSplitMode", "HorizontalSplitPosition");
        let down = split("VerticalSplitMode", "VerticalSplitPosition");
        let is_frozen = across.0 == 2.0 || down.0 == 2.0;
        // Splits that are not frozen count in pixels.
        let unit = if is_frozen { 1.0 } else { 15.0 };
        let split = (across.1 * unit, down.1 * unit);
        let (col, row) = (
            self.index("CursorPositionX", MAX_COLS),
            self.index("CursorPositionY", MAX_ROWS),
        );
        let mut selection = Element::new("selection");
        if split == (0.0, 0.0) {
            // Without a split the lower left pane is the only one.
            if (bottom, left) != (0, 0) {
                e.set_attr("topLeftCell", &cell_name(bottom, left));
            }
        } else {
            let active = match (split.0 > 0.0, split.1 > 0.0) {
                (true, true) => 0,
                (true, false) => 1,
                _ => 2,
            };
            if (top, left) != (0, 0) && split.1 > 0.0 || left > 0 {
                e.set_attr(
                    "topLeftCell",
                    &cell_name(if split.1 > 0.0 { top } else { bottom }, left),
                );
            }
            let pane = Pane {
                split,
                first: (bottom, if split.0 > 0.0 { right } else { left }),
                active,
                is_frozen,
            };
            e.push(pane.element());
            if let Some(name) = pane_name(active.into()) {
                selection.set_attr("pane", name);
            }
        }
        let cell = Area::cell(row, col);
        if (row, col) != (0, 0) || !e.children.is_empty() {
            e.push(selection.with("activeCell", cell).with("sqref", cell));
        }
        e
    }
}

impl Views {
    pub fn read(root: &Element) -> Self {
        let mut out = Self::default();
        root.walk(&mut |e| {
            if e.local() == "config-item-set" && name(e).ends_with("configuration-settings") {
                for key in ["ShowZeroValues", "HasColumnRowHeaders", "ShowGrid"] {
                    if let Some(value) = items(e).0.remove(key) {
                        out.common.0.entry(key.to_owned()).or_insert(value);
                    }
                }
            }
            if e.local() != "config-item-map-indexed"
                || name(e) != "Views"
                || !out.sheets.is_empty()
            {
                return;
            }
            let Some(view) = e.child("config-item-map-entry") else {
                return;
            };
            let own = items(view);
            out.active_name = own.0.get("ActiveTable").cloned();
            for (key, value) in own.0 {
                out.common.0.insert(key, value);
            }
            let tables = view
                .all("config-item-map-named")
                .find(|e| name(e) == "Tables");
            for entry in tables
                .into_iter()
                .flat_map(Element::elements)
                .take(MAX_ENTRIES)
            {
                out.sheets.insert(name(entry), items(entry));
            }
        });
        out
    }

    /// Finds the sheet in front among the names of all sheets as the file has them.
    pub fn find_active(&mut self, names: &[String]) {
        let place = names
            .iter()
            .position(|n| Some(n) == self.active_name.as_ref());
        self.active = place.unwrap_or(0);
    }

    pub fn of(&self, sheet: &str) -> View {
        let mut view = self.common.clone();
        // Where the first sheet is and how large it is shown is not for all others.
        for key in [
            "PositionLeft",
            "PositionRight",
            "PositionTop",
            "PositionBottom",
            "CursorPositionX",
            "CursorPositionY",
        ] {
            view.0.remove(key);
        }
        if let Some(own) = self.sheets.get(sheet) {
            view.0.extend(own.0.clone());
        }
        view
    }
}
