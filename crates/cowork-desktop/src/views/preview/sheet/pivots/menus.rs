//! The menus of the pivot table panel.

use cowork_office::sheets::pivot::{
    Axis, DataField, Function, GroupBy, GroupKind, Item, Order, Pivot, ShowAs,
};
use rune::{El, ScrollSpec, Tx, col};
use rune_kit::Kit;
use serde_json::{Value, json};

use super::form::{self, Kind};
use super::{
    Choice, Place, Task, add, choose_items, choose_source, delete, field_at, names, open, put,
    set_field, set_value, shift, wish,
};
use crate::state::AppState;
use crate::theme::ThemeTokens;
use crate::views::base::{self, MenuRow, Trailing};
use crate::views::preview::sheet::SheetView;
use crate::views::preview::sheet::menus::item;
use crate::views::preview::sheet::slicers;

const WIDTH: f32 = 264.0;
/// Values that the rows and columns can be sorted by, and fields that can be added, at most.
const MAX_SORTS: usize = 4;
const MAX_FIELDS: usize = 500;

const FUNCTIONS: [(Function, &str); 11] = [
    (Function::Sum, "Sum"),
    (Function::Count, "Count"),
    (Function::CountNumbers, "Count of numbers"),
    (Function::Average, "Average"),
    (Function::Max, "Largest"),
    (Function::Min, "Smallest"),
    (Function::Product, "Product"),
    (Function::StdDev, "Standard deviation of a sample"),
    (Function::StdDevP, "Standard deviation"),
    (Function::Var, "Variance of a sample"),
    (Function::VarP, "Variance"),
];

pub(super) const SHOWN_AS: [(ShowAs, &str); 15] = [
    (ShowAs::Normal, "The value itself"),
    (ShowAs::PercentOfTotal, "% of the grand total"),
    (ShowAs::PercentOfColumn, "% of the column total"),
    (ShowAs::PercentOfRow, "% of the row total"),
    (ShowAs::PercentOf, "% of another item"),
    (ShowAs::PercentOfParentRow, "% of the group above"),
    (ShowAs::PercentOfParentColumn, "% of the group to the left"),
    (ShowAs::PercentOfParent, "% of the group of a field"),
    (ShowAs::RunningTotal, "Running total"),
    (ShowAs::PercentRunningTotal, "% running total"),
    (ShowAs::Difference, "Change from the one before"),
    (ShowAs::PercentDifference, "% change from the one before"),
    (ShowAs::RankDescending, "Rank, largest first"),
    (ShowAs::RankAscending, "Rank, smallest first"),
    (ShowAs::Index, "Index"),
];

const GROUPS: [(&str, &[&str]); 6] = [
    ("Years", &["years"]),
    ("Quarters", &["quarters"]),
    ("Months", &["months"]),
    ("Days", &["days"]),
    ("Years and months", &["years", "months"]),
    ("Years and quarters", &["years", "quarters"]),
];

/// The button that a menu belongs to, and its rows.
pub(in crate::views::preview::sheet) fn rows(
    v: &SheetView,
    choice: Choice,
    k: &Kit,
    t: &ThemeTokens,
) -> (String, Vec<El>) {
    let anchor = match choice {
        Choice::Add(place) => format!("sheet-pivot-add-{}", place.key()),
        Choice::Field(place, at) | Choice::Group(place, at) => chip_key(place, at),
        Choice::Function(at) | Choice::ShowAs(at) => chip_key(Place::Values, at),
        Choice::Answer(at) => match v.task() {
            Some(Task::Form(own)) => {
                let (anchor, rows) = form::answers(own, at, k, t);
                return (anchor, vec![list(rows)]);
            }
            _ => return (String::new(), Vec::new()),
        },
        Choice::More | Choice::Slicer => MORE.to_owned(),
    };
    let Some(pivot) = v.pivot() else {
        return (anchor, Vec::new());
    };
    let rows = match choice {
        Choice::Add(place) => fields_to_add(pivot, place, k, t),
        Choice::Field(Place::Values, at) => value_rows(pivot, at, k, t),
        Choice::Field(place, at) => {
            let mut rows = field_rows(pivot, place, at, k, t);
            if let Some(field) = field_at(pivot, place, at) {
                rows.push(base::menu_separator(t));
                rows.extend(slicers::add_rows(v, Some(field), k, t));
            }
            rows
        }
        Choice::Group(place, at) => group_rows(pivot, place, at, k, t),
        Choice::Function(at) => function_rows(pivot, at, k, t),
        Choice::ShowAs(at) => show_as_rows(pivot, at, k, t),
        // Answered above.
        Choice::Answer(_) => Vec::new(),
        Choice::Slicer => slicers::add_rows(v, None, k, t),
        Choice::More => more_rows(pivot, k, t),
    };
    (anchor, vec![list(rows)])
}

fn list(rows: Vec<El>) -> El {
    col()
        .key("list")
        .w(WIDTH)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .children(rows)
}

/// A row that opens a form in the panel.
fn asks(label: &str, kind: Kind, field: usize) -> MenuRow {
    MenuRow::new(label).on_click_tx(move |s, tx: &mut Tx| form::ask(s, kind, field, tx))
}

pub(super) const MORE: &str = "sheet-pivot-more";

pub(super) fn chip_key(place: Place, at: usize) -> String {
    format!("sheet-pivot-{}-{at}", place.key())
}

/// A row that opens another menu in the same place.
fn leads_to(label: &str, choice: Choice) -> MenuRow {
    MenuRow::new(label)
        .trailing(Trailing::Chevron)
        .on_click(move |s| open(s, choice))
}

fn fields_to_add(pivot: &Pivot, place: Place, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let is_free = |field: &usize| {
        let is_here = |at: usize| field_at(pivot, place, at) == Some(*field);
        let is_calculated = pivot.cache.fields[*field].formula.is_some();
        place == Place::Values || !is_calculated && !(0..names(pivot, place).len()).any(is_here)
    };
    let free: Vec<usize> = (0..pivot.fields.len()).filter(is_free).collect();
    if free.is_empty() {
        return vec![base::menu_header(k, t, "Every field is already here")];
    }
    let mut rows: Vec<El> = free
        .iter()
        .take(MAX_FIELDS)
        .map(|field| {
            let name = pivot.field_name(*field).to_string();
            let own = name.clone();
            item(name, move |s, _| add(s, place, &own)).build(k, t)
        })
        .collect();
    if free.len() > MAX_FIELDS {
        rows.push(base::menu_header(k, t, "Ask the agent to add other fields"));
    }
    rows
}

/// The rows that move a field or take it out.
fn moves(pivot: &Pivot, place: Place, at: usize, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let count = names(pivot, place).len();
    let field = field_at(pivot, place, at);
    let is_calculated = field.is_some_and(|f| pivot.cache.fields[f].formula.is_some());
    let mut rows = vec![base::menu_separator(t)];
    if at > 0 {
        let up = item("Move up", move |s, _| shift(s, place, at, at - 1));
        rows.push(up.build(k, t));
    }
    if at + 1 < count {
        let down = item("Move down", move |s, _| shift(s, place, at, at + 1));
        rows.push(down.build(k, t));
    }
    for to in Place::ALL {
        // The names of the values stand in the rows or columns.
        let fits = match field {
            Some(_) => !is_calculated,
            None => matches!(to, Place::Rows | Place::Columns),
        };
        if to != place && fits {
            let label = format!("Move to {}", to.key());
            rows.push(item(label, move |s, _| put(s, place, at, Some(to))).build(k, t));
        }
    }
    if field.is_some() {
        rows.push(base::menu_separator(t));
        let remove = item("Remove", move |s, _| put(s, place, at, None));
        rows.push(remove.build(k, t));
    }
    rows
}

fn field_rows(pivot: &Pivot, place: Place, at: usize, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let Some(field) = field_at(pivot, place, at) else {
        let mut rows = moves(pivot, place, at, k, t);
        rows.remove(0);
        return rows;
    };
    let own = &pivot.fields[field];
    let name = pivot.field_name(field).to_string();
    let sets = |label: String, settings: Value| {
        let name = name.clone();
        item(label, move |s, _| set_field(s, &name, settings.clone()))
    };
    let mut rows = Vec::new();
    if place != Place::Filters {
        let sorts = |label: String, order: Order, by: Option<usize>| {
            let is_on = own.order == order && own.order_by == by;
            let order = if order == Order::Ascending {
                "ascending"
            } else {
                "descending"
            };
            let by = by.map(|by| pivot.data[by].name.to_string());
            sets(label, json!({"sort": order, "sort_by": by}))
                .selected(is_on)
                .build(k, t)
        };
        rows.push(sorts("Sort A to Z".into(), Order::Ascending, None));
        rows.push(sorts("Sort Z to A".into(), Order::Descending, None));
        for (by, value) in pivot.data.iter().enumerate().take(MAX_SORTS) {
            let largest = format!("{}, largest first", value.name);
            rows.push(sorts(largest, Order::Descending, Some(by)));
            let smallest = format!("{}, smallest first", value.name);
            rows.push(sorts(smallest, Order::Ascending, Some(by)));
        }
        if !pivot.data.is_empty() && !form::across(pivot, field).is_empty() {
            let label = if place == Place::Rows {
                "Sort by one column…"
            } else {
                "Sort by one row…"
            };
            let is_on = !own.order_in.is_empty();
            rows.push(asks(label, Kind::Sort, field).selected(is_on).build(k, t));
        }
        rows.push(base::menu_separator(t));
    }
    let choose = MenuRow::new("Choose items…").on_click_tx(move |s, tx: &mut Tx| {
        close(s);
        choose_items(s, field, tx);
    });
    rows.push(choose.build(k, t));
    if place != Place::Filters {
        rows.push(asks("Filter…", Kind::Filter, field).build(k, t));
        let cache = &pivot.cache.fields[field];
        if cache.is_stored && cache.group.is_none() {
            rows.push(asks("Calculated item…", Kind::CalculatedItem, field).build(k, t));
        }
    }
    let axis = match place {
        Place::Rows => &pivot.rows,
        _ => &pivot.columns,
    };
    let is_field = |a: &Axis| matches!(a, Axis::Field(_));
    let has_inner = place != Place::Filters && axis.iter().skip(at + 1).any(is_field);
    if has_inner {
        let is_collapsed = own.items.iter().all(|i| i.collapsed);
        let label = if is_collapsed {
            "Show details"
        } else {
            "Hide details"
        };
        rows.push(sets(label.into(), json!({"collapsed": !is_collapsed})).build(k, t));
        let has = own.has_subtotal();
        rows.push(
            sets("Subtotals".into(), json!({"subtotals": !has}))
                .selected(has)
                .build(k, t),
        );
    }
    if !steps(pivot, field).is_empty() {
        rows.push(leads_to("Group", Choice::Group(place, at)).build(k, t));
    }
    rows.extend(moves(pivot, place, at, k, t));
    rows
}

/// The groups that fit the values of a field, with the setting for each.
fn steps(pivot: &Pivot, field: usize) -> Vec<(String, Value)> {
    let cache = &pivot.cache.fields;
    let base = cache[field].group.as_ref().map_or(field, |g| g.base);
    let Some(base) = cache.get(base).filter(|f| f.is_stored) else {
        return Vec::new();
    };
    if base.has_dates() {
        let groups = GROUPS.iter();
        return groups
            .map(|(label, by)| ((*label).to_owned(), json!({"by": by})))
            .collect();
    }
    let mut ends: Option<(f64, f64)> = None;
    for value in &base.items {
        match value {
            Item::Number(n) => {
                let (low, high) = ends.unwrap_or((*n, *n));
                ends = Some((low.min(*n), high.max(*n)));
            }
            Item::Blank => {}
            _ => return Vec::new(),
        }
    }
    let range = ends.map_or(0.0, |(low, high)| high - low);
    if !range.is_finite() || range <= 0.0 {
        return Vec::new();
    }
    // Round steps that make some 2 to 50 groups.
    let small = 10_f64.powf((range / 5.0).log10().floor());
    [1.0, 2.0, 5.0]
        .iter()
        .map(|times| {
            // Dividing keeps steps such as 0.1 free of rounding errors.
            let step = if small < 1.0 {
                times / (1.0 / small).round()
            } else {
                times * small
            };
            (format!("Steps of {step}"), json!({"by": step}))
        })
        .collect()
}

fn group_rows(pivot: &Pivot, place: Place, at: usize, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let Some(field) = field_at(pivot, place, at) else {
        return Vec::new();
    };
    let name = pivot.field_name(field).to_string();
    let now = pivot.cache.fields[field].group.as_ref();
    let is_on = |by: &Value| match now.map(|g| &g.kind) {
        Some(GroupKind::Steps(steps)) if steps.by == GroupBy::Range => {
            by.as_f64() == Some(steps.interval)
        }
        Some(GroupKind::Steps(steps)) => {
            // One of several steps is a field of its own.
            by.as_array()
                .is_some_and(|by| by.len() == 1 && by[0] == steps.by.name())
        }
        _ => false,
    };
    let sets = |label: String, group: Value| {
        let name = name.clone();
        item(label, move |s, _| {
            set_field(s, &name, json!({"group": group.clone()}));
        })
    };
    let mut rows: Vec<El> = steps(pivot, field)
        .into_iter()
        .map(|(label, group)| {
            let is_on = is_on(&group["by"]);
            sets(label, group).selected(is_on).build(k, t)
        })
        .collect();
    rows.push(asks("Other groups…", Kind::Group, field).build(k, t));
    if now.is_some() {
        rows.push(base::menu_separator(t));
        rows.push(sets("Ungroup".into(), Value::Null).build(k, t));
    }
    rows
}

fn value_rows(pivot: &Pivot, at: usize, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let mut rows = vec![
        leads_to("Summarize by", Choice::Function(at)).build(k, t),
        leads_to("Show as", Choice::ShowAs(at)).build(k, t),
    ];
    rows.extend(moves(pivot, Place::Values, at, k, t));
    rows
}

fn function_rows(pivot: &Pivot, at: usize, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let Some(own) = pivot.data.get(at) else {
        return Vec::new();
    };
    let row = |(function, label): &(Function, &str)| {
        let settings = json!({"function": function.op_name()});
        item(*label, move |s, _| set_value(s, at, settings.clone()))
            .selected(own.function == *function)
            .build(k, t)
    };
    FUNCTIONS.iter().map(row).collect()
}

/// The field that values are compared along: the innermost one of the rows, or else of the columns.
fn compared_along(pivot: &Pivot, own: &DataField) -> Option<String> {
    let is_there = |field: usize| {
        let axis = Axis::Field(field);
        pivot.rows.contains(&axis) || pivot.columns.contains(&axis)
    };
    let inner = |axes: &[Axis]| {
        axes.iter().rev().find_map(|axis| match axis {
            Axis::Field(field) => Some(*field),
            Axis::Values => None,
        })
    };
    let now = (own.show_as.needs_field() && is_there(own.base_field)).then_some(own.base_field);
    let field = now
        .or_else(|| inner(&pivot.rows))
        .or_else(|| inner(&pivot.columns))?;
    Some(pivot.field_name(field).to_string())
}

fn show_as_rows(pivot: &Pivot, at: usize, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let Some(own) = pivot.data.get(at) else {
        return Vec::new();
    };
    let along = compared_along(pivot, own);
    let row = |(show, label): &(ShowAs, &str)| {
        let mut settings = json!({"show_as": show.op_name()});
        if show.needs_field() {
            settings["base_field"] = json!(along.as_ref()?);
        }
        if show.needs_item() {
            settings["base_item"] = json!("previous");
        }
        let row = item(*label, move |s, _| set_value(s, at, settings.clone()));
        Some(row.selected(own.show_as == *show).build(k, t))
    };
    // The others make sense only with an answer of the person, which the form asks for.
    let needs_answer = |show: ShowAs| {
        use ShowAs::{Index, PercentOf, PercentOfParent, PercentOfParentColumn};
        matches!(
            show,
            PercentOf | PercentOfParent | PercentOfParentColumn | Index
        ) && show != own.show_as
    };
    let simple = SHOWN_AS.iter().filter(|s| !needs_answer(s.0));
    let mut rows: Vec<El> = simple.filter_map(row).collect();
    rows.push(base::menu_separator(t));
    rows.push(asks("Choose what to compare with…", Kind::Compare(at), own.field).build(k, t));
    rows
}

fn more_rows(pivot: &Pivot, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let delete = item("Delete pivot table", |s, _| delete(s))
        .danger(true)
        .build(k, t);
    let source = MenuRow::new("Change data…").on_click_tx(|s, tx: &mut Tx| {
        close(s);
        choose_source(s, tx);
    });
    if pivot.why_only_excel().is_some() {
        return vec![delete];
    }
    if pivot.lacks_data() {
        return vec![source.build(k, t), delete];
    }
    let sets = |label: &str, is_on: bool, settings: Value| {
        item(label, move |s, _| wish(s, settings.clone()))
            .selected(is_on)
            .build(k, t)
    };
    let layout = match (pivot.outline, pivot.compact) {
        (true, true) => "compact",
        (true, false) => "outline",
        (false, _) => "tabular",
    };
    let form = |label: &str, name: &str| sets(label, layout == name, json!({"layout": name}));
    vec![
        source.build(k, t),
        base::menu_separator(t),
        form("Compact", "compact"),
        form("Outline", "outline"),
        form("Table", "tabular"),
        base::menu_separator(t),
        sets(
            "Total row",
            pivot.total_row,
            json!({"total_row": !pivot.total_row}),
        ),
        sets(
            "Total column",
            pivot.total_column,
            json!({"total_column": !pivot.total_column}),
        ),
        sets(
            "Merged labels",
            pivot.merge_labels,
            json!({"merge_labels": !pivot.merge_labels}),
        ),
        base::menu_separator(t),
        asks("Calculated field…", Kind::CalculatedField, 0).build(k, t),
        leads_to("Add slicer", Choice::Slicer).build(k, t),
        base::menu_separator(t),
        delete,
    ]
}

fn close(s: &mut AppState) {
    if let Some(v) = super::view_mut(s) {
        v.menu = None;
    }
}
