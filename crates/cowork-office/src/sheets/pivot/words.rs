//! A pivot table in words, for a model that decides what to read or change.

use super::change::VALUES_NAME;
use super::tree::item_name;
use super::{Axis, Compare, Filter, FilterKind, Pivot, ShowAs, Source};
use crate::sheets::formula::rewrite::quote_sheet;
use crate::sheets::model::Value;
use crate::sheets::numfmt::{format_value, general};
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
        Source::Ranges(_) | Source::File { .. } | Source::Other(_) => String::new(),
    }
}

/// Where the data comes from, for a person. Empty when nobody knows.
pub fn data(pivot: &Pivot) -> String {
    let words = |source: &Source| match source {
        Source::Range { sheet, area } => format!("{}!{area}", quote_sheet(sheet)),
        Source::Name(name) => name.clone(),
        _ => String::new(),
    };
    match &pivot.cache.source {
        Source::Ranges(parts) => some(parts.iter().map(|p| words(&p.place)).collect(), 4),
        Source::File {
            file,
            place: Some(place),
        } => format!("{} in {file}", words(place)),
        Source::File { file, place: None } => file.clone(),
        source => words(source),
    }
}

/// A filter as part of a sentence that starts with its field, such as "is before 1/31/2026".
pub fn filter(pivot: &Pivot, filter: &Filter) -> String {
    let of = pivot.data.get(filter.measure);
    let of = of.map_or_else(String::new, |d| quoted(&d.name));
    let ends = |compare: Compare, first: String, second: String| {
        if compare.is_range() {
            format!("{first} and {second}")
        } else {
            first
        }
    };
    let rank = |top: bool| if top { "top" } else { "bottom" };
    match &filter.kind {
        FilterKind::Name(compare, first, second) => {
            let ends = ends(*compare, quoted(first), quoted(second));
            format!("{} {ends}", compare.words())
        }
        FilterKind::Date {
            compare,
            first,
            second,
            ..
        } => {
            let words = match compare {
                Compare::Less => "is before",
                Compare::LessOrEqual => "is on or before",
                Compare::Greater => "is after",
                Compare::GreaterOrEqual => "is on or after",
                other => other.words(),
            };
            let date = |v: &f64| {
                let format = if v.fract() == 0.0 {
                    "m/d/yyyy"
                } else {
                    "m/d/yyyy h:mm"
                };
                format_value(format, &Value::Number(*v), pivot.date1904).text
            };
            format!("{words} {}", ends(*compare, date(first), date(second)))
        }
        FilterKind::Period(period) => {
            format!("is in {}", period.words()).replace("is in today", "is today")
        }
        FilterKind::Value(compare, first, second) => {
            let ends = ends(*compare, general(*first), general(*second));
            format!("has {of} that {} {ends}", compare.words())
        }
        FilterKind::Top { count, top } => {
            format!("is in the {} {} by {of}", rank(*top), general(*count))
        }
        FilterKind::TopPercent { percent, top } => {
            format!("is in the {} {}% by {of}", rank(*top), general(*percent))
        }
        FilterKind::TopSum { sum, top } => format!(
            "is in the {} items that add up to {} of {of}",
            rank(*top),
            general(*sum)
        ),
    }
}

/// The parts of a pivot table in one line: where it is, what it reads, and how it is laid out.
pub fn describe(pivot: &Pivot) -> String {
    let mut parts = vec![format!("{} {}", quoted(&pivot.name), pivot.frame().whole())];
    let source = data(pivot);
    if !source.is_empty() {
        parts.push(format!("source {}", one_line(&source)));
    }
    if pivot.cache.source.is_outside() && pivot.why_fixed().is_none() {
        parts.push("its data is outside this file, which has a copy of it".into());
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
    for own in &pivot.filters {
        let name = quoted(&pivot.field_name(own.field));
        parts.push(format!(
            "{name} is filtered: {}",
            one_line(&filter(pivot, own))
        ));
    }
    let unused = (0..pivot.fields.len())
        .filter(|f| !pivot.is_on_axis(*f) && !pivot.data.iter().any(|d| d.field == *f));
    let unused: Vec<String> = unused.map(|f| quoted(&pivot.field_name(f))).collect();
    if !unused.is_empty() {
        parts.push(format!("unused fields {}", some(unused, MAX_FIELDS)));
    }
    parts.join("; ")
}
