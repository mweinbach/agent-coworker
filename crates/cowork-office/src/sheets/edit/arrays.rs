//! Formulas that fill a fixed area together, and input rules that are copied to other cells.

use serde_json::Value as Json;

use super::Editor;
use super::cells::Content;
use super::structure::each_rule;
use crate::sheets::formula::rewrite::wrapping_shift;
use crate::sheets::model::Area;
use crate::sheets::sheet_xml::ORDER;
use crate::sheets::xml::Element;

const HOW: &str = "Give one formula as \"value\" for the whole \"range\" of an array.";

impl Editor<'_> {
    /// Puts one formula into an area, whose cells show the parts of its result.
    pub fn set_array(
        &mut self,
        range: &str,
        sheet: &Option<String>,
        value: &Json,
    ) -> Result<String, String> {
        let (sheet, area) = self.place(range, sheet)?;
        self.limited(area)?;
        let formula = value.as_str().and_then(|t| t.trim().strip_prefix('='));
        let formula = formula.filter(|t| !t.is_empty()).ok_or(HOW)?;
        if self
            .merges(sheet)?
            .iter()
            .any(|m| m.intersect(area).is_some())
        {
            return Err(
                "Merged cells cannot be part of an array formula. Unmerge them first.".into(),
            );
        }
        if area.cells() > 1 && self.tables_at(sheet, area)?.next().is_some() {
            return Err("A table cannot have a formula that fills several cells.".into());
        }
        for row in area.top..=area.bottom {
            for col in area.left..=area.right {
                self.set_cell(sheet, row, col, Content::Empty)?;
            }
        }
        let (row, col) = (area.top, area.left);
        self.set_cell(sheet, row, col, Content::Formula(formula.to_owned()))?;
        // Its area is given, so it does not grow with its result.
        self.typed.remove(&(sheet, row, col));
        let xml = self.xml_mut(sheet)?;
        let mut e = xml.cell_or_new(row, col);
        if let Some(f) = e.child_mut("f") {
            f.set_attr("t", "array");
            f.set_attr("ref", &area.to_string());
        }
        xml.set_cell(row, col, e);
        self.formula_areas.remove(&sheet);
        self.touch(sheet, area);
        Ok(format!("Set {} to one formula.", self.name_of(sheet, area)))
    }

    /// Gives cells the input rules of others. Cells without a rule take theirs away.
    pub fn copy_checks(
        &mut self,
        from: (usize, Area),
        to: (usize, Area),
    ) -> Result<String, String> {
        let (source, target) = (from.1, to.1);
        let tiles = |target: u32, source: u32| {
            if target.is_multiple_of(source) {
                target / source
            } else {
                1
            }
        };
        let down = tiles(target.rows(), source.rows());
        let across = tiles(target.cols(), source.cols());
        self.limited(Area::new((0, 0), (down - 1, across - 1)))?;
        let list = |e: &Element| -> Vec<Area> {
            let areas = e.attr("sqref").unwrap_or_default();
            areas.split_whitespace().filter_map(Area::parse).collect()
        };
        let checks = self.xml(from.0)?.doc.root.child("dataValidations");
        let checks: Vec<Element> = checks
            .into_iter()
            .flat_map(Element::elements)
            .filter(|e| list(e).iter().any(|a| a.intersect(source).is_some()))
            .cloned()
            .collect();
        let filled = Area::new(
            (target.top, target.left),
            (
                target.top + down * source.rows() - 1,
                target.left + across * source.cols() - 1,
            ),
        );
        let mut new = Vec::new();
        for check in checks {
            let old = list(&check);
            let mut places = Vec::new();
            for tile in 0..down * across {
                let rows = target.top + tile / across * source.rows();
                let cols = target.left + tile % across * source.cols();
                for part in old.iter().filter_map(|a| a.intersect(source)) {
                    places.push(Area::new(
                        (part.top - source.top + rows, part.left - source.left + cols),
                        (
                            part.bottom - source.top + rows,
                            part.right - source.left + cols,
                        ),
                    ));
                }
            }
            // Formulas are written for the corner of all cells of a rule.
            let corner = |all: &[Area]| {
                let top = all.iter().map(|a| a.top).min().unwrap_or(0);
                let left = all.iter().map(|a| a.left).min().unwrap_or(0);
                (i64::from(top), i64::from(left))
            };
            let (first, own) = (corner(&old), corner(&places));
            let shift = (own.0 - first.0, own.1 - first.1);
            let mut holder = Element::new("rules").with_child(check);
            each_rule(&mut holder, &["dataValidation"], &mut |_, formula| {
                let text = wrapping_shift(&formula.text(), shift.0, shift.1);
                formula.set_text(&text);
            });
            let names: Vec<String> = places.iter().map(Area::to_string).collect();
            if let Some(mut check) = holder.elements_mut().next().map(|e| e.clone()) {
                check.set_attr("sqref", &names.join(" "));
                check.remove_attr("uid");
                new.push(check);
            }
        }
        self.clear_rules(to.0, "dataValidation", filled)?;
        let count = new.len();
        if count > 0 {
            let root = &mut self.xml_mut(to.0)?.doc.root;
            let checks = root.ensure_ordered("dataValidations", ORDER);
            new.into_iter().for_each(|check| checks.push(check));
            let count = checks.elements().count();
            checks.set_attr("count", &count.to_string());
        }
        Ok(format!(
            "Copied {count} input rules to {}.",
            self.name_of(to.0, filled)
        ))
    }
}
