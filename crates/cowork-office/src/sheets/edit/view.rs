//! How a sheet is shown: its zoom, what is left out, and where it starts.

use serde::Deserialize;

use super::Editor;
use super::sheets::WORKBOOK_ORDER;
use crate::sheets::model::{Area, Visibility};
use crate::sheets::xml::Element;

/// The parts of a view that are asked for less often. What is missing stays.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewMore {
    /// Hidden so that only a macro shows it again.
    pub very_hidden: Option<bool>,
    pub zoom: Option<u32>,
    pub headings: Option<bool>,
    pub zeros: Option<bool>,
    pub formulas: Option<bool>,
    pub mode: Option<String>,
    pub corner: Option<String>,
    /// What applies to the window and not to one sheet.
    pub tabs: Option<bool>,
}

impl ViewMore {
    fn changes_sheet(&self) -> bool {
        let Self {
            very_hidden: _,
            zoom,
            headings,
            zeros,
            formulas,
            mode,
            corner,
            tabs: _,
        } = self;
        zoom.is_some()
            || headings.is_some()
            || zeros.is_some()
            || formulas.is_some()
            || mode.is_some()
            || corner.is_some()
    }

    fn apply(&self, view: &mut Element) -> Result<(), String> {
        if let Some(zoom) = self.zoom {
            if !(10..=400).contains(&zoom) {
                return Err("\"zoom\" is between 10 and 400 percent.".into());
            }
            for name in ["zoomScale", "zoomScaleNormal"] {
                match zoom {
                    100 => view.remove_attr(name),
                    zoom => view.set_attr(name, &zoom.to_string()),
                }
            }
        }
        for (name, value, usual) in [
            ("showRowColHeaders", self.headings, true),
            ("showZeros", self.zeros, true),
            ("showFormulas", self.formulas, false),
        ] {
            match value {
                None => {}
                Some(value) if value == usual => view.remove_attr(name),
                Some(value) => view.set_attr(name, if value { "1" } else { "0" }),
            }
        }
        match self.mode.as_deref() {
            None => {}
            Some("normal") => view.remove_attr("view"),
            Some("page_breaks") => view.set_attr("view", "pageBreakPreview"),
            Some("page_layout") => view.set_attr("view", "pageLayout"),
            Some(other) => {
                return Err(format!(
                    "\"{other}\" is not a view. Use normal, page_breaks, or page_layout."
                ));
            }
        }
        if let Some(corner) = &self.corner {
            let cell = Area::parse(corner).filter(|a| a.cells() == 1);
            let cell = cell.ok_or("\"corner\" is a cell such as \"A20\".")?;
            // With frozen panes the part that scrolls has its own corner.
            let holder = match view.child_mut("pane") {
                Some(pane) => pane,
                None => view,
            };
            match (cell.top, cell.left) {
                (0, 0) => holder.remove_attr("topLeftCell"),
                _ => holder.set_attr("topLeftCell", &cell.to_string()),
            }
        }
        Ok(())
    }
}

impl Editor<'_> {
    pub fn change_view(&mut self, sheet: usize, more: &ViewMore) -> Result<(), String> {
        if more.changes_sheet() {
            more.apply(self.view_mut(sheet)?)?;
        }
        if let Some(is_shown) = more.tabs {
            self.workbook_changed = true;
            let root = &mut self.file.workbook.root;
            let views = root.ensure_ordered("bookViews", WORKBOOK_ORDER);
            let view = views.ensure_ordered("workbookView", &["workbookView"]);
            match is_shown {
                true => view.remove_attr("showSheetTabs"),
                false => view.set_attr("showSheetTabs", "0"),
            }
        }
        if more.very_hidden == Some(true) {
            if self.file.sheets[sheet].visibility == Visibility::Visible {
                return Err("\"very_hidden\" needs \"hidden\": true as well.".into());
            }
            if let Some(entry) = self.sheet_list()?.elements_mut().nth(sheet) {
                entry.set_attr("state", "veryHidden");
            }
            self.file.sheets[sheet].visibility = Visibility::VeryHidden;
        }
        Ok(())
    }
}
