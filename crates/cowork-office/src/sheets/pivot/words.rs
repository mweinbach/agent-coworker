//! A pivot table in words, for a model that decides what to read or change.

use super::change::VALUES_NAME;
use super::tree::item_name;
use super::{Axis, Pivot, ShowAs, Source};
use crate::sheets::formula::rewrite::quote_sheet;
use crate::sheets::text::one_line;

const MAX_FIELDS: usize = 40;
const MAX_ITEMS: usize = 12;

fn quoted(name: &str) -> String {
    format!("\"{}\"", one_line(name))
}

fn some(names: Vec<String>, most: usize) -> String {
    let more = names.len().saturating_sub(most);
    let mut text = names[..names.len() - more].join(", ");
    if more > 0 {
        text.push_str(&format!(", and {more} more"));
    }
    text
}

/// Where the data comes from, as an operation writes it.
pub fn source(pivot: &Pivot) -> String {
    match &pivot.cache.source {
        Source::Range { sheet, area } => format!("{}!{area}", quote_sheet(sheet)),
        Source::Name(name) => name.clone(),
        Source::Other(_) => String::new(),
    }
}

/// The parts of a pivot table in one line: where it is, what it reads, and how it is laid out.
pub fn describe(pivot: &Pivot) -> String {
    let mut parts = vec![format!("{} {}", quoted(&pivot.name), pivot.frame().whole())];
    let source = source(pivot);
    if !source.is_empty() {
        parts.push(format!("source {}", one_line(&source)));
    }
    let axis = |levels: &[Axis]| {
        let name = |level: &Axis| match level {
            Axis::Field(field) => quoted(&pivot.field_name(*field)),
            Axis::Values => VALUES_NAME.into(),
        };
        some(levels.iter().map(name).collect(), MAX_FIELDS)
    };
    let pages: Vec<Axis> = pivot.pages.iter().map(|p| Axis::Field(p.field)).collect();
    for (name, levels) in [
        ("rows", &pivot.rows),
        ("columns", &pivot.columns),
        ("filters", &pages),
    ] {
        if !levels.is_empty() {
            parts.push(format!("{name} {}", axis(levels)));
        }
    }
    let values = pivot.data.iter().map(|d| {
        let field = quoted(&pivot.field_name(d.field));
        let mut text = format!("{} ({} of {field}", quoted(&d.name), d.function.op_name());
        if let Some(show) = ShowAs::NAMES.iter().find(|n| n.0 == d.show_as)
            && d.show_as != ShowAs::Normal
        {
            text.push_str(&format!(", {}", show.2));
        }
        text + ")"
    });
    parts.push(format!("values {}", some(values.collect(), MAX_FIELDS)));
    for (index, field) in pivot.fields.iter().enumerate() {
        let page = pivot.pages.iter().find(|p| p.field == index);
        let only = page.and_then(|p| p.item);
        let shown = |i: &&super::PivotItem| !i.gone && only.is_some_and(|o| o == i.item);
        let name = |i: &super::PivotItem| quoted(&item_name(pivot, index, i));
        let chosen: Vec<String> = field.items.iter().filter(shown).map(name).collect();
        let hidden = field.items.iter().filter(|i| i.hidden && !i.gone);
        let hidden: Vec<String> = hidden.map(name).collect();
        let own = quoted(&pivot.field_name(index));
        if !chosen.is_empty() {
            parts.push(format!("{own} shows only {}", some(chosen, MAX_ITEMS)));
        } else if !hidden.is_empty() {
            parts.push(format!("{own} hides {}", some(hidden, MAX_ITEMS)));
        }
    }
    let unused = (0..pivot.fields.len())
        .filter(|f| !pivot.is_on_axis(*f) && !pivot.data.iter().any(|d| d.field == *f));
    let unused: Vec<String> = unused.map(|f| quoted(&pivot.field_name(f))).collect();
    if !unused.is_empty() {
        parts.push(format!("unused fields {}", some(unused, MAX_FIELDS)));
    }
    parts.join("; ")
}
