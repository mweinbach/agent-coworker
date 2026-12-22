//! The settings of the chosen slicer, and the menus that add one.

use cowork_office::sheets::layout::slicer::slicer_colors;
use cowork_office::sheets::numfmt::NumberFormat;
use cowork_office::sheets::pivot::filter::has_dates;
use cowork_office::sheets::pivot::{Pivot, Source};
use cowork_office::sheets::slicers::{Face, Level, Slicer, Targets};
use rune::{El, el, row};
use rune_kit::Kit;
use serde_json::{Value, json};

use super::{add, clear, face, set};
use crate::state::AppState;
use crate::theme::ThemeTokens;
use crate::views::base;
use crate::views::preview::sheet::chart_card::{TITLE, card_field, menu_button};
use crate::views::preview::sheet::drawings::Picked;
use crate::views::preview::sheet::menus::item;
use crate::views::preview::sheet::{Menu, SheetView, rgb};

/// Columns of buttons to choose from. The agent sets others.
const COLUMNS: u32 = 8;
/// Fields and pivot tables that a menu lists.
const MOST: usize = 100;

/// The menus of a slicer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::views::preview::sheet) enum Choice {
    /// How long the steps of a timeline are.
    Level,
    Columns,
    Style,
    /// The pivot tables that it filters.
    Pivots,
}

impl Choice {
    fn key(self) -> &'static str {
        match self {
            Self::Level => "sheet-slicer-level",
            Self::Columns => "sheet-slicer-columns",
            Self::Style => "sheet-slicer-style",
            Self::Pivots => "sheet-slicer-pivots",
        }
    }
}

/// The settings in the card of the chosen slicer.
pub(in crate::views::preview::sheet) fn settings(
    v: &SheetView,
    line: El,
    picked: &Picked,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let Some(slicer) = v.slicer(picked.index) else {
        return line;
    };
    let button = |label: &str, help: &str, choice: Choice| {
        menu_button(label.into(), Menu::Slicer(picked.index, choice), v, k)
            .key(choice.key())
            .help(help.to_owned())
    };
    let mut line = line.child(card_field(
        TITLE,
        "Caption",
        "No caption",
        &picked.title,
        k,
        t,
    ));
    if !slicer.is_timeline() {
        line = line.child(button(
            "Columns",
            "Buttons next to each other",
            Choice::Columns,
        ));
    }
    line = line.child(button("Style", "Colors", Choice::Style));
    if matches!(slicer.targets, Targets::Pivots(_)) && slicer.obstacle.is_none() {
        line = line.child(button(
            "Filters",
            "Which pivot tables it filters",
            Choice::Pivots,
        ));
    }
    line
}

/// The rows of a slicer in the menu of a drawing.
pub(in crate::views::preview::sheet) fn drawing_rows(
    v: &SheetView,
    k: &Kit,
    t: &ThemeTokens,
) -> Vec<El> {
    let Some((slicer, index)) = v.picked_slicer().zip(v.picked.as_ref().map(|p| p.index)) else {
        return Vec::new();
    };
    let is_on = v.can_slice(slicer) && slicer.is_filtering();
    let shows = slicer.shows_caption;
    let name = slicer.name.clone();
    let caption = move |s: &mut AppState, _: &mut rune::Tx| {
        set(s, &name, json!({"show_caption": !shows}));
    };
    vec![
        item("Clear filter", move |s, _| clear(s, index))
            .disabled(!is_on)
            .build(k, t),
        item("Show caption", caption).selected(shows).build(k, t),
    ]
}

/// The button that a menu belongs to, and its rows.
pub(in crate::views::preview::sheet) fn menu_rows(
    v: &SheetView,
    index: usize,
    choice: Choice,
    k: &Kit,
    t: &ThemeTokens,
) -> (String, Vec<El>) {
    let Some(slicer) = v.slicer(index) else {
        return (choice.key().to_owned(), Vec::new());
    };
    let sets = |label: String, wish: Value| {
        let name = slicer.name.clone();
        item(label, move |s, _| set(s, &name, wish.clone()))
    };
    match (choice, &slicer.face) {
        (Choice::Level, Face::Timeline(own)) => {
            let rows = Level::NAMES.iter().map(|(level, name)| {
                let label = format!("{}{}", name[..1].to_uppercase(), &name[1..]);
                sets(label, json!({"level": name}))
                    .selected(own.level == *level)
                    .build(k, t)
            });
            // The first pane that shows the timeline has the button.
            let pane = v.pane_of(index).unwrap_or_default();
            (face::part_key(index, "level", pane), rows.collect())
        }
        (Choice::Columns, Face::Buttons(own)) => {
            let rows = (1..=COLUMNS).map(|n| {
                sets(n.to_string(), json!({"columns": n}))
                    .selected(own.columns == n)
                    .build(k, t)
            });
            (choice.key().to_owned(), rows.collect())
        }
        (Choice::Style, _) => (choice.key().to_owned(), styles(v, slicer, t)),
        (Choice::Pivots, _) => (choice.key().to_owned(), pivots(v, slicer, k, t)),
        _ => (choice.key().to_owned(), Vec::new()),
    }
}

/// The styles of Excel in their colors: light ones above dark ones.
fn styles(v: &SheetView, slicer: &Slicer, t: &ThemeTokens) -> Vec<El> {
    let kind = if slicer.is_timeline() { "Time" } else { "" };
    let own = slicer.style.as_deref().unwrap_or("SlicerStyleLight1");
    let rows = ["Light", "Dark"].map(|tone| {
        let cells = (1..=6).map(|n| {
            let short = format!("SlicerStyle{tone}{n}");
            let is_on = own.trim_start_matches("Time") == short;
            let style = format!("{kind}{short}");
            let colors = slicer_colors(Some(&style), &v.book.theme);
            let label = format!("{tone} {n}");
            let name = slicer.name.clone();
            el().key(style.clone())
                .role("menuitem")
                .label(label.clone())
                .help(label)
                .size(26.0, 20.0)
                .radius(4.0)
                .fill(rgb(colors.chosen.0))
                .outline(
                    if is_on { 2.0 } else { 1.0 },
                    if is_on { 1.0 } else { 0.0 },
                    if is_on { t.accent } else { t.border },
                )
                .cursor(rune::Cursor::Pointer)
                .focusable(true)
                .on_press(move |s: &mut AppState| {
                    if let Some(v) = super::view_mut(s) {
                        v.menu = None;
                    }
                    set(s, &name, json!({"style": style}));
                })
        });
        row().key(tone).px(10.0).py(4.0).gap(7.0).children(cells)
    });
    rows.into()
}

/// Every pivot table that could share the slicer, with those that do ticked.
fn pivots(v: &SheetView, slicer: &Slicer, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let Targets::Pivots(own) = &slicer.targets else {
        return Vec::new();
    };
    let all: Vec<(&str, &Pivot)> = v
        .book
        .sheets
        .iter()
        .flat_map(|s| s.pivots.iter().map(|p| (s.name.as_str(), &**p)))
        .collect();
    let is_own = |sheet: &str, pivot: &Pivot| {
        let mut own = own.iter();
        own.any(|o| o.sheet == sheet && o.name == pivot.name)
    };
    let first = all.iter().find(|(sheet, pivot)| is_own(sheet, pivot));
    let fits = |pivot: &Pivot| {
        let Some((_, first)) = first else {
            return false;
        };
        let is_readable = !matches!(pivot.cache.source, Source::Other(_));
        pivot.why_fixed().is_none()
            && (pivot.cache.part == first.cache.part
                || is_readable && pivot.cache.source == first.cache.source)
    };
    let full = |sheet: &str, name: &str| format!("{sheet}!{name}");
    let now: Vec<String> = own.iter().map(|o| full(&o.sheet, &o.name)).collect();
    let listed = all
        .iter()
        .filter(|(sheet, pivot)| is_own(sheet, pivot) || fits(pivot))
        .take(MOST);
    let mut rows = vec![base::menu_header(k, t, "Pivot tables it filters")];
    rows.extend(listed.map(|(sheet, pivot)| {
        let is_on = is_own(sheet, pivot);
        let this = full(sheet, &pivot.name);
        let mut wish = now.clone();
        if is_on {
            wish.retain(|n| *n != this);
        } else {
            wish.push(this);
        }
        let name = slicer.name.clone();
        let label = format!("{} on {sheet}", pivot.name);
        item(label, move |s, _| set(s, &name, json!({"pivots": wish})))
            .selected(is_on)
            // One without anything to filter would be of no use.
            .disabled(is_on && now.len() == 1)
            .build(k, t)
    }));
    rows
}

/// The rows that add a slicer or timeline for one field, or for every field when none is given.
pub(in crate::views::preview::sheet) fn add_rows(
    v: &SheetView,
    field: Option<usize>,
    k: &Kit,
    t: &ThemeTokens,
) -> Vec<El> {
    let Some(pivot) = v.pivot().filter(|p| p.why_fixed().is_none()) else {
        return Vec::new();
    };
    let sheet = &v.sheet().name;
    let make = |label: String, field: &str, timeline: bool| {
        let wish = json!({
            "pivot": pivot.name, "sheet": sheet, "field": field, "timeline": timeline
        });
        item(label, move |s, _| add(s, wish.clone())).build(k, t)
    };
    let mut rows = Vec::new();
    let all = 0..pivot.fields.len();
    let wanted = all.filter(|f| field.is_none_or(|own| own == *f));
    for at in wanted.take(MOST) {
        let cache = &pivot.cache.fields[at];
        if cache.formula.is_some() {
            continue;
        }
        let name = &*cache.name;
        let label = match field {
            Some(_) => "Add slicer".to_owned(),
            None => name.to_owned(),
        };
        rows.push(make(label, name, false));
        // Only the format tells of dates in a field that the table does not use.
        let is_dated = has_dates(pivot, at) || NumberFormat::cached(&cache.format).is_date();
        if cache.is_stored && is_dated {
            let label = match field {
                Some(_) => "Add timeline".to_owned(),
                None => format!("{name}, as a timeline"),
            };
            rows.push(make(label, name, true));
        }
    }
    rows
}

/// The row that adds a slicer for the column of a table that the chosen cell is in.
pub(in crate::views::preview::sheet) fn table_row(
    v: &SheetView,
    k: &Kit,
    t: &ThemeTokens,
) -> Option<El> {
    let (row, col) = v.cursor;
    let mut tables = v.sheet().tables.iter();
    let table = tables.find(|own| own.area.contains(row, col) && own.header_rows > 0)?;
    let column = table.columns.get((col - table.area.left) as usize)?;
    let wish = json!({"table": table.name, "field": column});
    let label = format!("Add slicer for {column}");
    Some(item(label, move |s, _| add(s, wish.clone())).build(k, t))
}
