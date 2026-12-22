//! The settings of the chosen chart or picture, in a card next to it.

use cowork_office::sheets::charts::{Chart, LegendPlace, PlotKind};
use cowork_office::sheets::layout::chart_colors;
use rune::{El, Key, KeyEvent, TextEdit, Tx, col, el, icon, row, text};
use rune_kit::{ControlSize, Kit, TextInput};
use serde_json::{Value, json};

use super::drawings::{KINDS, Picked, chart_of, delete, kind_of, set, title_of};
use super::grid::Geometry;
use super::{INPUT, Menu, SheetView, commit, icons, rgb, slicers, view_mut};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{self, FilledInput, ToolbarButton, icons as base_icons};
use crate::views::shell::icons as shell_icons;

pub(super) const KIND: &str = "sheet-chart-kind";
pub(super) const LEGEND: &str = "sheet-chart-legend";
pub(super) const TITLE: &str = "sheet-chart-title";
const RANGE: &str = "sheet-chart-range";
const X_TITLE: &str = "sheet-chart-x-title";
const Y_TITLE: &str = "sheet-chart-y-title";
/// The height of a row of settings.
const ROW: f32 = 44.0;

/// Where a legend can be, by the names of the operations, with those for people.
pub(super) const LEGENDS: [(&str, &str); 5] = [
    ("none", "None"),
    ("top", "Top"),
    ("bottom", "Bottom"),
    ("left", "Left"),
    ("right", "Right"),
];

pub(super) fn color_key(index: usize) -> String {
    format!("sheet-chart-color-{index}")
}

/// Where the legend of a chart is.
fn legend_of(chart: &Chart) -> &'static str {
    match chart.legend {
        None => "none",
        Some(LegendPlace::Top) => "top",
        Some(LegendPlace::Bottom) => "bottom",
        Some(LegendPlace::Left) => "left",
        Some(LegendPlace::Right) => "right",
    }
}

fn picked_chart(v: &SheetView) -> Option<&Chart> {
    chart_of(v.picked_drawing()?)
}

pub(super) fn picked_legend(v: &SheetView) -> Option<&'static str> {
    picked_chart(v).map(legend_of)
}

fn has_labels(chart: &Chart) -> bool {
    let mut series = chart.plots.iter().flat_map(|p| &p.series);
    series.any(|s| s.labels)
}

/// Gives one series or slice of the chosen chart another color.
pub(super) fn set_color(s: &mut AppState, index: usize, color: &str) {
    let mut colors = vec![Value::Null; index];
    colors.push(json!(color));
    set(s, "colors", Value::Array(colors));
}

/// Opens a menu, after what was typed is used.
fn open_menu(menu: Menu) -> impl Fn(&mut AppState) + 'static {
    move |s: &mut AppState| {
        if commit(s)
            && let Some(v) = view_mut(s)
        {
            v.menu = Some(menu.clone());
        }
    }
}

pub(super) fn menu_button(name: String, menu: Menu, v: &SheetView, k: &Kit) -> El {
    let label = name.clone();
    base::quiet_button(name)
        .control_size(ControlSize::Small)
        .expanded(v.menu.as_ref() == Some(&menu))
        .label_with(move |font, ink| {
            row()
                .center_y()
                .gap(layout::SPACE_XS)
                .child(text(label.clone()).font(font).color(ink))
                .child(icon(&base_icons::CHEVRON_DOWN, 14.0).color(ink))
        })
        .on_press(open_menu(menu))
        .build(k)
}

fn field_of<'a>(picked: &'a mut Picked, key: &str) -> &'a mut TextEdit {
    match key {
        TITLE => &mut picked.title,
        X_TITLE => &mut picked.x_title,
        Y_TITLE => &mut picked.y_title,
        _ => &mut picked.range,
    }
}

impl SheetView {
    pub(super) fn drawing_card(&self, g: &Geometry, k: &Kit, t: &ThemeTokens) -> Option<El> {
        if self.drag.is_some() || !self.can_edit {
            return None;
        }
        let picked = self.picked.as_ref()?;
        let drawing = self.picked_drawing()?;
        let frame = self.frame(picked.index)?;
        let [x, y, _, h] = g.panes().iter().find_map(|p| {
            self.frame_in(g, p, frame)
                .map(|[x, y, w, h]| [p.x + x, p.y + y, w, h])
        })?;
        let (width, height) = g.size();
        let chart = chart_of(drawing);
        let is_slicer = self.picked_slicer().is_some();
        let own = match chart {
            Some(_) => 540.0,
            None if is_slicer => 460.0,
            None => 220.0,
        };
        let own = f32::min(own, width - 24.0).max(120.0);
        let line = || {
            row()
                .w_full()
                .h(ROW)
                .px(layout::SPACE_SM)
                .gap(layout::SPACE_XS)
                .center_y()
        };
        let first = match chart {
            Some(chart) => {
                let kind = kind_of(chart);
                let name = KINDS.iter().find(|n| Some(n.0) == kind);
                let name = name.map_or("Combined", |n| n.1);
                let is_open = picked.shows_look;
                line()
                    .child(
                        menu_button(name.into(), Menu::ChartKind, self, k)
                            .key(KIND)
                            .help("Chart type"),
                    )
                    .child(card_field(
                        TITLE,
                        "Chart title",
                        "No title",
                        &picked.title,
                        k,
                        t,
                    ))
                    .child(card_field(
                        RANGE,
                        "Data range",
                        "Several ranges",
                        &picked.range,
                        k,
                        t,
                    ))
                    .child(
                        ToolbarButton::new(&icons::LOOK, "Colors, legend, and labels")
                            .open(is_open)
                            .on_click(move |s: &mut AppState| {
                                let picked = view_mut(s).and_then(|v| v.picked.as_mut());
                                if let Some(picked) = picked {
                                    picked.shows_look = !is_open;
                                }
                            })
                            .build(k, t)
                            .key("sheet-chart-look"),
                    )
            }
            None if is_slicer => slicers::settings(self, line(), picked, k, t),
            None => line().child(
                text(title_of(drawing))
                    .font(t.ui_small)
                    .color(t.text_base)
                    .truncate()
                    .grow(1.0)
                    .shrink(),
            ),
        };
        let mut rows = vec![
            first.child(
                ToolbarButton::new(&shell_icons::TRASH, "Delete")
                    .on_click_tx(|s: &mut AppState, tx: &mut Tx| {
                        delete(s);
                        tx.focus(INPUT, false);
                    })
                    .build(k, t)
                    .key("sheet-drawing-delete"),
            ),
        ];
        if let Some(chart) = chart.filter(|_| picked.shows_look) {
            rows.push(self.words_row(line(), chart, picked, k, t));
            let colors = self.colors_row(line(), chart, t);
            rows.extend(colors);
        }
        let own_height = ROW * rows.len() as f32;
        let card = col()
            .key("sheet-drawing-card")
            .role("toolbar")
            .label(if chart.is_some() {
                "Chart settings"
            } else {
                "Drawing settings"
            })
            .w(own)
            .h(own_height)
            .children(rows);
        // Below the drawing, or above it when there is no room, or else over its end.
        let (below, above) = (y + h + 10.0, y - own_height - 10.0);
        let last = height - own_height - 16.0;
        let top = if below <= last {
            below
        } else if above >= g.heading().1 {
            above
        } else {
            last
        };
        let left = x.min(width - own - 16.0).max(g.heading().0 + 4.0);
        Some(
            base::popover_surface(k, t, card)
                .absolute(left, top)
                // Presses between the fields do not reach the cells.
                .on_drag(|_: &mut AppState, _, _| {}),
        )
    }

    /// The legend, the labels, and the names of the axes.
    fn words_row(&self, line: El, chart: &Chart, picked: &Picked, k: &Kit, t: &ThemeTokens) -> El {
        let has_labels = has_labels(chart);
        let line = line
            .child(
                menu_button("Legend".into(), Menu::ChartLegend, self, k)
                    .key(LEGEND)
                    .help("Where the legend is"),
            )
            .child(
                ToolbarButton::new(&icons::LABELS, "Data labels")
                    .toggled(has_labels)
                    .on_click(move |s: &mut AppState| {
                        if commit(s) {
                            set(s, "labels", json!(!has_labels));
                        }
                    })
                    .build(k, t)
                    .key("sheet-chart-labels"),
            );
        let kind = chart.plots.first().map(|p| p.kind);
        let (x, y) = match kind {
            // Slices have no axes.
            None | Some(PlotKind::Pie(_)) => return line,
            Some(PlotKind::Bar(_)) => ("Vertical axis title", "Horizontal axis title"),
            _ => ("Horizontal axis title", "Vertical axis title"),
        };
        line.child(card_field(X_TITLE, x, x, &picked.x_title, k, t))
            .child(card_field(Y_TITLE, y, y, &picked.y_title, k, t))
    }

    /// The color of each series, or of each slice.
    fn colors_row(&self, line: El, chart: &Chart, t: &ThemeTokens) -> Option<El> {
        let colors = chart_colors(chart, &self.book);
        if colors.is_empty() {
            return None;
        }
        let dots = colors
            .into_iter()
            .enumerate()
            .map(|(index, (name, color))| {
                let is_open = self.menu == Some(Menu::ChartColor(index));
                el().key(color_key(index))
                    .role("button")
                    .label(format!("Color of {name}"))
                    .help(name)
                    .size(20.0, 20.0)
                    .radius(4.0)
                    .fill(rgb(color))
                    .outline(
                        if is_open { 2.0 } else { 1.0 },
                        if is_open { 1.0 } else { 0.0 },
                        if is_open { t.accent } else { t.border },
                    )
                    .cursor(rune::Cursor::Pointer)
                    .focusable(true)
                    .on_press(open_menu(Menu::ChartColor(index)))
            });
        let dots = row()
            .key("sheet-chart-colors")
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .h_full()
            .center_y()
            .px(3.0)
            .gap(layout::SPACE_SM)
            .scroll_x()
            .children(dots);
        let label = text("Colors").font(t.ui_small).color(t.text_muted);
        Some(line.child(label.px(layout::SPACE_SM)).child(dots))
    }
}

pub(super) fn card_field(
    key: &'static str,
    label: &str,
    empty: &str,
    edit: &TextEdit,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let input = TextInput::new(edit)
        .label(label.to_owned())
        .placeholder(empty.to_owned())
        .on_edit(move |s: &mut AppState| {
            let view = s.preview_ui.sheet.as_deref_mut();
            match view.and_then(|v| v.picked.as_mut()) {
                Some(picked) => field_of(picked, key),
                None => &mut s.preview_ui.retired_field,
            }
        })
        .on_submit(|s: &mut AppState, tx: &mut Tx| {
            if commit(s) {
                tx.focus(INPUT, false);
            }
        });
    col()
        .key(key)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .help(label.to_owned())
        .on_key_preview(|s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
            let is_escape = ev.key == Key::Escape;
            if is_escape && let Some(v) = view_mut(s) {
                v.pick_again(v.picked_name());
                v.error = v.error.take().filter(|_| v.is_refused);
                tx.focus(INPUT, false);
            }
            is_escape
        })
        .child(FilledInput::new(input, edit).build(k, t))
}
