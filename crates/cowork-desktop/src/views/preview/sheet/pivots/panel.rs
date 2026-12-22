//! The panel beside the cells: the fields of the pivot table in use, or a form.

use std::collections::HashSet;
use std::path::Path;

use cowork_office::sheets::model::Area;
use cowork_office::sheets::pivot::{Pivot, words};
use rune::{El, ScrollSpec, TextEdit, Tx, col, row, text};
use rune_kit::{ControlSize, Kit, SegmentedControl};

use super::form::{self, Form};
use super::menus::{MORE, chip_key};
use super::{
    Choice, Place, SOURCE, Task, apply_items, end_task, field_at, finish, finish_form, names, op,
    open, refresh, view, view_mut,
};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{
    self, FilledField, PaneHeader, SelectTrigger, ToolbarButton, checkbox_label, primary_button,
    quiet_button, search_field, secondary_button,
};
use crate::views::preview::sheet::{INPUT, Menu, SheetView, icons};
use crate::views::shell::icons as shell_icons;

pub(super) const SEARCH: &str = "sheet-pivot-search";
const WIDTH: f32 = 252.0;
/// Narrower than this, the panel goes below the cells.
const SIDE_BY_SIDE: f32 = 620.0;
const LOW: f32 = 220.0;
/// Items that are listed at once. The search finds the others.
const MAX_ITEMS: usize = 200;

/// The cells, with the panel next to them.
pub(in crate::views::preview::sheet) fn beside(
    grid: El,
    v: &SheetView,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let is_narrow = v.pivots.is_narrow;
    let frame = if is_narrow {
        col()
    } else {
        row().items_stretch()
    };
    let frame = frame
        .key("spreadsheet-frame")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .on_layout_tx(|s: &mut AppState, [_, _, w, _], tx| {
            let is_narrow = w < SIDE_BY_SIDE;
            match view_mut(s) {
                Some(v) if v.pivots.is_narrow != is_narrow => {
                    v.pivots.is_narrow = is_narrow;
                    tx.instant();
                }
                _ => tx.live_only(),
            }
        })
        .child(grid.min_w(0.0));
    if !v.shows_panel() {
        return frame;
    }
    let Some(panel) = panel(v, k, t) else {
        return frame;
    };
    let panel = panel.key("sheet-pivot-panel").fill(t.panel_bg);
    if is_narrow {
        frame
            .child(base::hairline(t))
            .child(panel.w_full().h(LOW).shrink())
    } else {
        frame
            .child(base::vertical_hairline(t).h_full())
            .child(panel.w(WIDTH).h_full().shrink())
    }
}

fn panel(v: &SheetView, k: &Kit, t: &ThemeTokens) -> Option<El> {
    let parts = match v.task() {
        Some(Task::New {
            source,
            on_new_sheet,
        }) => new_form(v, source, *on_new_sheet, k, t),
        Some(Task::Source { source, .. }) => source_form(source, k, t),
        Some(Task::File { path, source, .. }) => file_form(path, source, k, t),
        Some(Task::Items {
            pivot,
            field,
            query,
            hidden,
        }) => items_form(pivot, *field, query, hidden, k, t),
        Some(Task::Form(form)) => question_form(v, form, k, t),
        None => fields(v, v.pivot()?, k, t),
    };
    let panel = col().min_h(0.0).children(parts);
    // The keys of a form do not go to the cells.
    Some(match v.task() {
        Some(_) => panel.on_escape(end_task),
        None => panel,
    })
}

fn body() -> El {
    col()
        .key("body")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .px(layout::SPACE_LG)
        .py(layout::SPACE_MD)
        .gap(layout::SPACE_MD)
}

pub(super) fn hint(words: impl Into<String>, t: &ThemeTokens) -> El {
    let hint = text(words.into()).font(t.ui_small).color(t.text_muted);
    hint.wrap().w_full()
}

fn close_button(label: &str, k: &Kit, t: &ThemeTokens, run: fn(&mut AppState, &mut Tx)) -> El {
    ToolbarButton::new(&icons::CLOSE, label)
        .muted(true)
        .on_click_tx(run)
        .build(k, t)
        .key("sheet-pivot-close")
}

/// The lists of fields, each with a button that adds one.
fn fields(v: &SheetView, pivot: &Pivot, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let why_fixed = pivot.why_fixed();
    let can_change = v.can_edit && why_fixed.is_none();
    let mut header = PaneHeader::new(&pivot.name);
    if v.can_edit {
        header = header
            .action(
                ToolbarButton::new(&shell_icons::REFRESH, "Refresh")
                    .help(if pivot.cache.source.is_outside() {
                        "Read the data again from a file"
                    } else {
                        "Read the data again"
                    })
                    .muted(true)
                    .disabled(pivot.why_only_excel().is_some())
                    .on_click_tx(|s, tx| {
                        refresh(s, tx);
                        tx.focus(INPUT, false);
                    })
                    .build(k, t)
                    .key("sheet-pivot-refresh"),
            )
            .action(
                ToolbarButton::new(&shell_icons::MORE_HORIZONTAL, "More")
                    .muted(true)
                    .open(v.menu == Some(Menu::Pivot(Choice::More)))
                    .on_click(|s| open(s, Choice::More))
                    .build(k, t)
                    .key(MORE),
            );
    }
    let hide = close_button("Hide", k, t, |s, tx| {
        if let Some(v) = view_mut(s) {
            v.pivots.is_closed = true;
        }
        tx.focus(INPUT, false);
    });
    let mut body = body();
    if let Some(why) = why_fixed {
        let note = format!("This pivot table keeps its last values. {why}");
        body = body.child(hint(note, t).key("sheet-pivot-why"));
    }
    if let Some(why) = pivot.cache.source.why_unread()
        && why_fixed.is_none()
    {
        let help = if v.can_edit {
            " Changes here use the copy of the data in this file. To update it, choose Refresh and pick a workbook or CSV file with the data."
        } else {
            ""
        };
        body = body.child(hint(format!("{why}{help}"), t).key("sheet-pivot-outside"));
    }
    let source = words::data(pivot);
    if !source.is_empty() {
        body = body.child(hint(format!("Data: {source}"), t).key("sheet-pivot-data"));
    }
    for place in Place::ALL {
        body = body.child(list(v, pivot, place, can_change, k, t));
    }
    vec![header.action(hide).build(k, t), body]
}

fn list(
    v: &SheetView,
    pivot: &Pivot,
    place: Place,
    can_change: bool,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let is_open = |choice: Choice| v.menu == Some(Menu::Pivot(choice));
    let mut title = row().w_full().center_y().child(
        text(place.name())
            .font(k.ty.ui_medium)
            .color(t.text_base)
            .role("heading")
            .grow(1.0),
    );
    if can_change {
        title = title.child(
            ToolbarButton::new(&shell_icons::PLUS, format!("Add to {}", place.key()))
                .muted(true)
                .open(is_open(Choice::Add(place)))
                .on_click(move |s| open(s, Choice::Add(place)))
                .build(k, t)
                .key(format!("sheet-pivot-add-{}", place.key())),
        );
    }
    let mut list = col()
        .key(place.key())
        .w_full()
        .gap(layout::SPACE_XS)
        .child(title.h(layout::TOOLBAR_BUTTON_SIZE));
    for (at, name) in names(pivot, place).into_iter().enumerate() {
        let is_filtered = field_at(pivot, place, at)
            .is_some_and(|f| place != Place::Values && has_hidden_items(pivot, f));
        let shown = if is_filtered {
            format!("{name} (filtered)")
        } else {
            name.clone()
        };
        let key = chip_key(place, at);
        let is_open = match v.menu {
            Some(Menu::Pivot(Choice::Field(p, i) | Choice::Group(p, i))) => (p, i) == (place, at),
            Some(Menu::Pivot(Choice::Function(i) | Choice::ShowAs(i))) => {
                (Place::Values, i) == (place, at)
            }
            _ => false,
        };
        list = list.child(if can_change {
            SelectTrigger::new(Some(shown))
                .label(format!("{name} in {}", place.key()))
                .open(is_open)
                .on_click(move |s| open(s, Choice::Field(place, at)))
                .build(k, t)
                .w_full()
                .key(key)
        } else {
            row()
                .key(key)
                .w_full()
                .h(layout::FIELD_HEIGHT)
                .px(layout::FIELD_PX)
                .center_y()
                .radius(layout::RADIUS_MD)
                .fill(t.fill_soft)
                .child(text(shown).font(t.body).color(t.text_base).truncate())
        });
    }
    list
}

fn has_hidden_items(pivot: &Pivot, field: usize) -> bool {
    let page = pivot.pages.iter().find(|p| p.field == field);
    page.is_some_and(|p| p.item.is_some())
        || pivot.fields[field]
            .items
            .iter()
            .any(|i| i.hidden && !i.gone)
        || pivot.filters.iter().any(|f| f.field == field)
}

fn form_header(title: &str, k: &Kit, t: &ThemeTokens) -> El {
    PaneHeader::new(title)
        .action(close_button("Cancel", k, t, end_task))
        .build(k, t)
}

pub(super) fn labeled(label: &str, field: El, t: &ThemeTokens) -> El {
    col()
        .w_full()
        .gap(layout::SPACE_XS)
        .child(hint(label, t))
        .child(field)
}

fn source_field(label: &str, example: &str, source: &TextEdit, k: &Kit, t: &ThemeTokens) -> El {
    let field = FilledField::new(source)
        .label("Data")
        .placeholder(example)
        .on_edit(|s| {
            let v = s.preview_ui.sheet.as_deref_mut();
            match v.and_then(|v| v.pivots.task.as_mut()) {
                Some(
                    Task::New { source, .. }
                    | Task::Source { source, .. }
                    | Task::File { source, .. },
                ) => source,
                _ => &mut s.preview_ui.retired_field,
            }
        })
        .on_submit(finish_form)
        .build(k, t)
        .key(SOURCE);
    labeled(label, field, t)
}

/// Asks where the data is in this workbook.
fn own_source_field(source: &TextEdit, k: &Kit, t: &ThemeTokens) -> El {
    let label = "Data, with names in its first row";
    source_field(label, "Sheet1!A1:D100", source, k, t)
}

fn submit(label: &str, k: &Kit) -> El {
    primary_button(label)
        .control_size(ControlSize::Small)
        .on_press(finish_form)
        .build(k)
        .key("sheet-pivot-submit")
}

fn question_form(v: &SheetView, form: &Form, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let mut buttons = row().gap(layout::SPACE_SM).child(submit("Apply", k));
    if let Some((label, wish)) = form.removal() {
        let remove = secondary_button(label)
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                let op = view(s).and_then(|v| op(v, "change_pivot", wish.clone()));
                finish(s, op, tx);
            })
            .build(k)
            .key("sheet-pivot-remove");
        buttons = buttons.child(remove);
    }
    let body = body().children(form::lines(form, v.menu.as_ref(), k, t));
    vec![form_header(&form.title(), k, t), body.child(buttons)]
}

/// Asks where the data is in a file with several sheets.
fn file_form(path: &Path, source: &TextEdit, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let label = format!("Sheet or cells with the data in {name}");
    let body = body().child(source_field(&label, "Sheet1", source, k, t));
    vec![
        form_header("Refresh from file", k, t),
        body.child(row().child(submit("Refresh", k))),
    ]
}

fn source_form(source: &TextEdit, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let body = body().child(own_source_field(source, k, t));
    vec![
        form_header("Change data", k, t),
        body.child(row().child(submit("Change", k))),
    ]
}

fn new_form(
    v: &SheetView,
    source: &TextEdit,
    on_new_sheet: bool,
    k: &Kit,
    t: &ThemeTokens,
) -> Vec<El> {
    let place = base::segmented_control(
        SegmentedControl::new(
            &["New sheet", "Chosen cell"],
            Some(usize::from(!on_new_sheet)),
        )
        .fit()
        .label("Where to put it")
        .on_pick(|s: &mut AppState, index, tx: &mut Tx| {
            if let Some(v) = view_mut(s)
                && let Some(Task::New { on_new_sheet, .. }) = &mut v.pivots.task
            {
                *on_new_sheet = index == 0;
            }
            tx.settle();
        }),
        k,
    );
    let mut body = body().child(own_source_field(source, k, t)).child(labeled(
        "Where to put it",
        row().child(place),
        t,
    ));
    if !on_new_sheet {
        let cell = v.named(Area::cell(v.cursor.0, v.cursor.1));
        let words = format!("It starts at {cell}. Click another cell to change that.");
        body = body.child(hint(words, t).key("sheet-pivot-place"));
    }
    vec![
        form_header("New pivot table", k, t),
        body.child(row().child(submit("Create", k))),
    ]
}

/// Changes which items are hidden in the open list.
fn mark(s: &mut AppState, change: impl FnOnce(&Pivot, usize, &mut HashSet<usize>)) {
    if let Some(v) = view_mut(s)
        && let Some(Task::Items {
            pivot,
            field,
            hidden,
            ..
        }) = &mut v.pivots.task
    {
        change(pivot, *field, hidden);
    }
}

fn items_form(
    pivot: &Pivot,
    field: usize,
    query: &TextEdit,
    hidden: &HashSet<usize>,
    k: &Kit,
    t: &ThemeTokens,
) -> Vec<El> {
    let items = &pivot.fields[field].items;
    let is_there = |at: usize| !items[at].gone;
    let find = search_field(query, "Search items")
        .on_edit(|s| {
            let v = s.preview_ui.sheet.as_deref_mut();
            match v.and_then(|v| v.pivots.task.as_mut()) {
                Some(Task::Items { query, .. }) => query,
                _ => &mut s.preview_ui.retired_field,
            }
        })
        .build(k, t)
        .key(SEARCH);
    let all = |label: &str, key: &str, hides: bool| {
        quiet_button(label)
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut AppState| {
                mark(s, |pivot, field, hidden| {
                    hidden.clear();
                    if hides {
                        hidden.extend(0..pivot.fields[field].items.len());
                    }
                });
            })
            .build(k)
            .key(key)
    };
    let wanted = query.text.trim().to_lowercase();
    let mut found = (0..items.len())
        .filter(|at| is_there(*at))
        .filter_map(|at| {
            let name = pivot.item_name(field, &items[at]);
            name.to_lowercase().contains(&wanted).then_some((at, name))
        });
    let shown: Vec<(usize, String)> = found.by_ref().take(MAX_ITEMS).collect();
    let has_more = found.next().is_some();
    let mut list = col()
        .key("sheet-pivot-items")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .px(layout::SPACE_LG)
        .pb(layout::SPACE_SM)
        .gap(layout::SPACE_SM);
    if shown.is_empty() {
        list = list.child(hint("No item has this name.", t));
    }
    for (at, name) in shown {
        let toggle = move |s: &mut AppState| {
            mark(s, |_, _, hidden| {
                if !hidden.remove(&at) {
                    hidden.insert(at);
                }
            });
        };
        let line = checkbox_label(!hidden.contains(&at), name, false, toggle, k, t);
        list = list.child(line.shrink().key(format!("sheet-pivot-item-{at}")));
    }
    if has_more {
        let words = format!("These are the first {MAX_ITEMS}. Search to find others.");
        list = list.child(hint(words, t));
    }
    let is_empty = (0..items.len()).all(|at| !is_there(at) || hidden.contains(&at));
    let top = col()
        .w_full()
        .shrink()
        .px(layout::SPACE_LG)
        .py(layout::SPACE_SM)
        .gap(layout::SPACE_XS)
        .child(find)
        .child(
            row()
                .child(all("Select all", "sheet-pivot-all", false))
                .child(all("Clear", "sheet-pivot-none", true)),
        );
    let foot = row()
        .w_full()
        .shrink()
        .px(layout::SPACE_LG)
        .py(layout::SPACE_SM)
        .gap(layout::SPACE_SM)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border_muted)
        .child(
            primary_button("Apply")
                .control_size(ControlSize::Small)
                .disabled(is_empty)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    apply_items(s);
                    tx.focus(INPUT, false);
                })
                .build(k)
                .key("sheet-pivot-apply"),
        )
        .child(
            secondary_button("Cancel")
                .control_size(ControlSize::Small)
                .on_press(end_task)
                .build(k)
                .key("sheet-pivot-cancel"),
        );
    let title = format!("Items of {}", pivot.field_name(field));
    vec![form_header(&title, k, t), top, list, foot]
}
