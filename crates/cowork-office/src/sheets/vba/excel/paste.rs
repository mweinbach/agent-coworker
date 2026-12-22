//! What pasting can take from cells besides values and looks: notes, input rules, and borders that
//! stay as they were.

use serde_json::{Map, Value as Json, json};

use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::Range;
use super::range_edit::cells_of;
use crate::sheets::model::{Area, Edge, LineStyle};
use crate::sheets::styles::to_hex;

/// Cells whose borders are put back one by one.
const MAX_BORDERS: u64 = 20_000;

fn edge_text(edge: Option<Edge>) -> Json {
    let Some(edge) = edge else {
        return "none".into();
    };
    let style = LineStyle::NAMES.iter().find(|n| n.1 == edge.style);
    format!("{} {}", style.map_or("thin", |s| s.0), to_hex(edge.color)).into()
}

impl Machine<'_> {
    pub(super) fn paste_notes(&mut self, source: &Range, target: &Range) -> Res<()> {
        let from = source.first()?;
        let sheet = self.excel.book.sheet(source.sheet)?;
        let notes = sheet.comments.iter();
        let notes = notes.filter(|c| from.contains(c.row, c.col));
        let notes: Vec<(u32, u32, String, String)> = notes
            .map(|c| (c.row, c.col, c.text.clone(), c.author.clone()))
            .collect();
        for place in target.all()? {
            let place = Self::target_of(from, place)?;
            for (row, col, text, author) in &notes {
                let first = (place.top + (row - from.top), place.left + (col - from.left));
                for row in (first.0..=place.bottom).step_by(from.rows() as usize) {
                    for col in (first.1..=place.right).step_by(from.cols() as usize) {
                        self.tick()?;
                        let cell = self.excel.book.name(target.sheet, Area::cell(row, col))?;
                        let op =
                            json!({"op": "note", "range": cell, "text": text, "author": author});
                        self.excel.book.apply(op)?;
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn paste_checks(&mut self, source: &Range, target: &Range) -> Res<()> {
        let from = source.first()?;
        for place in target.all()? {
            let place = Self::target_of(from, place)?;
            let op = json!({
                "op": "copy", "what": "validation",
                "from": self.excel.book.name(source.sheet, from)?,
                "to": self.excel.book.name(target.sheet, place)?,
            });
            self.excel.book.apply(op)?;
        }
        Ok(())
    }

    /// Pastes everything but the borders, which the target keeps.
    pub(super) fn paste_without_borders(&mut self, source: &Range, target: &Range) -> Res<()> {
        let from = source.first()?;
        let mut old = Vec::new();
        for place in target.all()? {
            let place = Self::target_of(from, place)?;
            let place = self.used_part(target.sheet, place)?;
            if place.cells() > MAX_BORDERS {
                return Err(Fault::excel(
                    "So many cells cannot be pasted without their borders.",
                ));
            }
            self.charge_steps(place.cells() as usize)?;
            let book = &self.excel.book;
            let sheet = book.sheet(target.sheet)?;
            for (row, col) in cells_of(place) {
                let style = book.model.style(sheet.style_at(row, col));
                old.push((row, col, style.borders.clone()));
            }
        }
        self.copy_cells(source, target, "all")?;
        for (row, col, borders) in old {
            let book = &self.excel.book;
            let style = book.sheet(target.sheet)?.style_at(row, col);
            if book.model.style(style).borders == borders {
                continue;
            }
            let sides = json!({
                "left": edge_text(borders.left), "right": edge_text(borders.right),
                "top": edge_text(borders.top), "bottom": edge_text(borders.bottom),
            });
            let look = Map::from_iter([("borders".to_owned(), sides)]);
            self.excel
                .book
                .look(target.sheet, Area::cell(row, col), look)?;
        }
        Ok(())
    }
}
