//! A workbook that is changed step by step while something reads it between the steps, as a macro
//! does. The changes go through the same operations as all others.

use serde_json::Value as Json;

use super::cells::{read_edge, read_look};
use super::ops::Look;
use super::{Editor, parse_ops};
use crate::sheets::formula::{Scope, recalculate};
use crate::sheets::model::{Borders, Edge, Style, Workbook};
use crate::sheets::styles::Change;
use crate::sheets::xlsx::KnownParts;
use crate::sheets::xml::Element;

pub struct LiveEdit<'a>(Editor<'a>);

impl<'a> LiveEdit<'a> {
    pub fn open(bytes: &'a [u8]) -> Result<Self, String> {
        Editor::open(bytes, &KnownParts::default()).map(Self)
    }

    /// Applies one operation. After an error the workbook can be half changed, so it has to be
    /// opened again.
    pub fn apply(&mut self, op: &Json) -> Result<(), String> {
        for op in parse_ops(&Json::Array(vec![op.clone()]))? {
            self.0.apply(&op)?;
        }
        Ok(())
    }

    /// The part of the file with a chart, which says more about it than the workbook does.
    pub fn chart(&mut self, sheet: usize, name: &str, nth: usize) -> Result<Element, String> {
        let part = self.0.chart_part(sheet, name, Some(nth))?;
        Ok(self.0.document(&part)?.root)
    }

    /// The workbook as it is now, with the values that its formulas have.
    pub fn read(&mut self) -> Result<Workbook, String> {
        let mut book = self.0.file.read()?;
        self.0.mark_arrays(&mut book)?;
        recalculate(&mut book, Scope::Changed(&self.0.touched));
        Ok(book)
    }
}

/// A style with a look as the "format" operation takes it. `edges` says which sides of the cell
/// are at the edge of the area: top, bottom, left, and right.
pub fn restyled(style: &Style, look: &Json, edges: [bool; 4]) -> Result<Style, String> {
    let look: Look = serde_json::from_value(look.clone()).map_err(|e| e.to_string())?;
    let patch = read_look(&look)?;
    let mut style = style.clone();
    style.fill = patch.filled(style.fill.as_ref());
    let font = &mut style.font;
    font.bold = patch.bold.unwrap_or(font.bold);
    font.italic = patch.italic.unwrap_or(font.italic);
    font.underline = patch.underline.unwrap_or(font.underline);
    font.strike = patch.strike.unwrap_or(font.strike);
    if let Some(name) = patch.font {
        font.name = name.into();
    }
    if let Some(size) = patch.size {
        font.size = size as _;
    }
    match patch.color {
        Change::Keep => {}
        Change::Clear => font.color = None,
        Change::Set(color) => font.color = Some(color),
    }
    font.script = patch.script.unwrap_or(font.script);
    style.unlocked = patch.locked.map_or(style.unlocked, |locked| !locked);
    style.hides_formula = patch.hides_formula.unwrap_or(style.hides_formula);
    if let Some(format) = patch.number_format {
        style.number_format = format.into();
    }
    let align = &mut style.align;
    align.horizontal = patch.horizontal.unwrap_or(align.horizontal);
    align.vertical = patch.vertical.unwrap_or(align.vertical);
    align.wrap = patch.wrap.unwrap_or(align.wrap);
    align.shrink = patch.shrink.unwrap_or(align.shrink);
    align.indent = patch.indent.unwrap_or(align.indent);
    align.rotation = patch.rotation.unwrap_or(align.rotation);
    if let Some(borders) = &look.borders {
        let pick = |options: [&Option<String>; 3]| {
            let text = options.into_iter().find_map(|o| o.as_deref());
            text.map_or(Ok(Change::Keep), read_edge)
        };
        let inside = |own: &Option<String>| pick([own, &borders.inside, &borders.all]);
        let outside = |own: &Option<String>| pick([own, &borders.outline, &borders.all]);
        let horizontal = inside(&borders.inside_horizontal)?;
        let vertical = inside(&borders.inside_vertical)?;
        let Borders {
            top,
            bottom,
            left,
            right,
            ..
        } = &mut style.borders;
        let [at_top, at_bottom, at_left, at_right] = edges;
        for (edge, is_outer, outer, inner) in [
            (top, at_top, outside(&borders.top)?, &horizontal),
            (bottom, at_bottom, outside(&borders.bottom)?, &horizontal),
            (left, at_left, outside(&borders.left)?, &vertical),
            (right, at_right, outside(&borders.right)?, &vertical),
        ] {
            change_edge(edge, if is_outer { &outer } else { inner });
        }
    }
    Ok(style)
}

fn change_edge(edge: &mut Option<Edge>, change: &Change<Edge>) {
    match change {
        Change::Keep => {}
        Change::Clear => *edge = None,
        Change::Set(new) => *edge = Some(*new),
    }
}
