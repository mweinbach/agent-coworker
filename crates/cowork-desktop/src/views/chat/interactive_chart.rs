//! Native chart surfaces share interaction state between the feed and expanded preview.
use std::{collections::VecDeque, rc::Rc};

use cowork_protocol::chart::{Chart, Kind, tick};
use rune::{Color, Cursor, El, Key, LineCap, Shape, canvas_with, col, el, icon, oklch, row, text};
use rune_kit::{Kit, PreviewFrame, image_zoom};

use crate::{state::AppState, theme::ThemeTokens, views::base};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Selection {
    index: Option<usize>,
    pinned: bool,
    hidden: u8,
    kind: Option<Kind>,
    /// The chart type choices are showing.
    choosing: bool,
}

fn series_hidden_bit(j: usize) -> u8 {
    if j < u8::BITS as usize { 1u8 << j } else { 0 }
}

fn sanitize_selection(mut sel: Selection, label_count: usize, series_count: usize) -> Selection {
    let mask = if series_count >= u8::BITS as usize {
        u8::MAX
    } else {
        (1u8 << series_count) - 1
    };
    sel.hidden &= mask;
    if sel.hidden.count_ones() as usize >= series_count {
        sel.hidden = 0;
    }
    sel.index = if label_count == 0 {
        None
    } else {
        sel.index.map(|i| i.min(label_count - 1))
    };
    sel
}

#[derive(Clone, Default)]
pub(crate) struct Charts {
    entries: Rc<VecDeque<(String, Selection)>>,
    pub(super) revision: u64,
}

impl Charts {
    fn get(&self, key: &str) -> Selection {
        self.entries
            .iter()
            .find(|(id, _)| id == key)
            .map(|e| e.1)
            .unwrap_or_default()
    }

    fn update(&mut self, key: &str, edit: impl FnOnce(&mut Selection)) -> bool {
        let previous = self.get(key);
        let mut next = previous;
        edit(&mut next);
        if previous == next {
            return false;
        }
        let entries = Rc::make_mut(&mut self.entries);
        entries.retain(|e| e.0 != key);
        entries.push_front((key.into(), next));
        entries.truncate(32);
        self.revision = self.revision.wrapping_add(1);
        true
    }
}

pub(super) struct Expanded {
    pub thread: String,
    key: String,
    data: Rc<Chart>,
    zoom: i32,
}

impl Expanded {
    pub fn overlay(&self, ui: &Charts, k: &Kit, t: &ThemeTokens, (w, h): (f32, f32)) -> El {
        let zoom = self.zoom as f32 / 100.;
        // Reflow categories so that the entire data range remains visible.
        let width = (w - 96.).clamp(240., 1152.) / zoom.max(1.);
        let height = ((h - 170.) / zoom.max(1.) - 182.).clamp(155., 620.);
        let chart = view(t, self.data.clone(), &self.key, ui, Some(height))
            .w(width)
            .scale(zoom);
        let content = col()
            .w_full()
            .h_full()
            .scroll(rune::ScrollSpec::default())
            .child(
                col()
                    .w_full()
                    .min_h((h - 150.).max((height + 182.) * zoom))
                    .center()
                    .child(chart),
            );
        PreviewFrame::new(content)
            .zoom(
                format!("{}%", self.zoom),
                |s: &mut AppState, _| adjust_zoom(s, -25),
                |s, _| adjust_zoom(s, 0),
                |s, _| adjust_zoom(s, 25),
            )
            .on_close(|s, _| s.chat_ui.image_viewer.close())
            .bar_fill(t.popover_bg)
            .build(k)
            // PreviewFrame normally consumes wheel events for its image zoom
            // handler. Let Rune route them to the viewport inside this modal.
            .on_wheel_any(|_, _| false)
            .role("dialog")
            .label("Interactive chart")
            .fill(t.app_bg)
            .transition(rune::Transition::none())
            .instant_changes()
    }
}

fn adjust_zoom(s: &mut AppState, delta: i32) {
    if let Some(preview) = &mut s.chat_ui.image_viewer.chart {
        preview.zoom = if delta == 0 {
            100
        } else {
            (preview.zoom + delta).clamp(50, 200)
        };
    }
}

fn color(dark: bool, j: usize) -> Color {
    let hue = [258., 176., 63., 304., 10., 220.][j];
    let l = if dark {
        0.76
    } else if j == 1 || j == 2 {
        0.60
    } else {
        0.55
    };
    oklch(l, if j == 5 { 0.085 } else { 0.17 }, hue)
}

pub(super) fn series_color(dark: bool, j: usize) -> Color {
    color(dark, j % 6)
}

fn expand_button(t: &ThemeTokens, key: &str, data: Rc<Chart>) -> El {
    let key = key.to_owned();
    button(t, "Expand chart", false)
        .help("Expand chart")
        .child(text("Expand").font(t.ui_small).color(t.text_muted))
        .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
            let Some(thread) = s.route().active_thread_id.clone() else {
                return;
            };
            s.chat_ui.image_viewer.chart = Some(Expanded {
                thread,
                key: key.clone(),
                data: data.clone(),
                zoom: 100,
            });
            tx.focus(image_zoom::KEY, false);
        })
}

fn button(t: &ThemeTokens, name: &str, active: bool) -> El {
    row()
        .items_center()
        .gap(6.)
        .radius(7.)
        .px(9.)
        .py(5.)
        .fill(if active {
            t.fill_soft
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(t.hover)
        .role("button")
        .label(name.to_owned())
        .focusable(true)
        .cursor(Cursor::Pointer)
}

fn stacked_bounds(data: &Chart, hidden: u8) -> (f64, f64) {
    let count = data.labels.len();
    let mut pos = vec![0.0_f64; count];
    let mut neg = vec![0.0_f64; count];
    for (j, series) in data.series.iter().enumerate() {
        let bit = series_hidden_bit(j);
        if bit != 0 && hidden & bit != 0 {
            continue;
        }
        for (i, &v) in series.values.iter().enumerate() {
            if v >= 0.0 {
                pos[i] += v;
            } else {
                neg[i] += v;
            }
        }
    }
    let mut lo = neg.into_iter().fold(0.0_f64, f64::min);
    let mut hi = pos.into_iter().fold(0.0_f64, f64::max);
    if let Some(target) = data.target {
        lo = lo.min(target);
        hi = hi.max(target);
    }
    if lo == hi {
        return (0.0, 1.0);
    }
    let magnitude = 10f64.powf(((hi - lo) / 4.).log10().floor().max(-300.));
    for factor in [
        1., 1.25, 1.5, 2., 2.5, 3., 4., 5., 6., 7.5, 8., 10., 12.5, 15., 20.,
    ] {
        let step = magnitude * factor;
        let below = (-lo / step).ceil();
        let above = (hi / step).ceil();
        if below + above <= 4. {
            let split = if hi == 0. { 4. } else { below };
            return (-split * step, (4. - split) * step);
        }
    }
    (lo, hi)
}

fn draw(t: ThemeTokens, data: Rc<Chart>, sel: Selection, height: f32) -> El {
    let sel = sanitize_selection(sel, data.labels.len(), data.series.len());
    canvas_with(move |[w, h], _| {
        let mut shape = Shape::new().view_box(w, h);
        let count = data.labels.len();
        if count == 0 {
            return shape;
        }
        let (lo, hi) = if sel.kind.unwrap_or(data.kind) == Kind::Stacked {
            stacked_bounds(&data, sel.hidden)
        } else {
            data.bounds()
        };
        let y = |v: f64| 8. + (h - 16.) * ((hi - v) / (hi - lo)) as f32;
        let step = w / count as f32;
        let x = |i: usize| (i as f32 + 0.5) * step;
        if let Some(i) = sel.index {
            shape = shape.rounded_rect(
                [step * i as f32 + 1., 0., (step - 2.).max(1.), h],
                6.,
                t.accent.alpha(if t.dark { 0.12 } else { 0.065 }),
            );
        }
        for i in 0..=4 {
            let py = 8. + (h - 16.) * i as f32 / 4.;
            shape = shape.rect([0., py, w, 1.], t.border_muted);
        }
        shape = shape.rect([0., y(0.), w, 1.], t.border_strong);
        let hidden_count = sel.hidden.count_ones() as usize;
        let visible = data.series.len().saturating_sub(hidden_count).max(1);
        let bar = (step * 0.68 / visible as f32).min(68.);
        let mut pos_stack = vec![0.0_f64; count];
        let mut neg_stack = vec![0.0_f64; count];
        let stacked_bar = (step * 0.68).min(68.);
        for (slot, (j, series)) in data
            .series
            .iter()
            .enumerate()
            .filter(|(j, _)| sel.hidden & series_hidden_bit(*j) == 0)
            .enumerate()
        {
            let ink = series_color(t.dark, j);
            match sel.kind.unwrap_or(data.kind) {
                Kind::Bar => {
                    for (i, &v) in series.values.iter().enumerate() {
                        let left = x(i) - bar * visible as f32 / 2. + bar * slot as f32;
                        let fill = if sel.index.is_some_and(|p| p != i) {
                            ink.alpha(0.63)
                        } else {
                            ink
                        };
                        shape = shape.rounded_rect(
                            [
                                left + bar * 0.05,
                                y(v).min(y(0.)),
                                bar * 0.9,
                                (y(v) - y(0.)).abs(),
                            ],
                            (bar / 5.).min(4.),
                            fill,
                        );
                    }
                }
                Kind::Stacked => {
                    for (i, &v) in series.values.iter().enumerate() {
                        let base = if v >= 0.0 { pos_stack[i] } else { neg_stack[i] };
                        let next = base + v;
                        if v >= 0.0 {
                            pos_stack[i] = next;
                        } else {
                            neg_stack[i] = next;
                        }
                        let left = x(i) - stacked_bar / 2.0;
                        let fill = if sel.index.is_some_and(|p| p != i) {
                            ink.alpha(0.63)
                        } else {
                            ink
                        };
                        let y0 = y(base);
                        let y1 = y(next);
                        let seg_h = (y1 - y0).abs();
                        if seg_h > 0.25 {
                            shape = shape.rounded_rect(
                                [left + 1.0, y0.min(y1), (stacked_bar - 2.0).max(1.0), seg_h],
                                if slot + 1 == visible {
                                    (stacked_bar / 6.).min(4.)
                                } else {
                                    0.0
                                },
                                fill,
                            );
                        }
                    }
                }
                Kind::Line | Kind::Area => {
                    let is_area = sel.kind.unwrap_or(data.kind) == Kind::Area;
                    let points: Vec<_> = series
                        .values
                        .iter()
                        .enumerate()
                        .map(|(i, &v)| [x(i), y(v)])
                        .collect();
                    if is_area && points.len() > 1 {
                        let base_y = y(0.0).clamp(8.0, h - 8.0);
                        let mut poly = Vec::with_capacity(points.len() + 2);
                        poly.push([points[0][0], base_y]);
                        poly.extend_from_slice(&points);
                        poly.push([points[points.len() - 1][0], base_y]);
                        shape = shape.fill(poly, ink.alpha(if t.dark { 0.22 } else { 0.14 }));
                    }
                    if points.len() > 1 {
                        shape = shape.stroke(points.clone(), 2.6, ink);
                    }
                    for (i, [px, py]) in points.into_iter().enumerate() {
                        let selected = sel.index == Some(i);
                        if !selected && step < 18. {
                            continue;
                        }
                        let r = if selected { 5. } else { 3.3 };
                        shape = shape.rounded_rect([px - r, py - r, r * 2., r * 2.], r, ink);
                    }
                }
                Kind::HorizontalBar => {}
            }
        }
        if let Some(target) = data.target {
            let py = y(target);
            for left in (0..w as usize).step_by(9) {
                shape = shape.line(
                    [left as f32, py],
                    [(left as f32 + 5.).min(w), py],
                    1.5,
                    LineCap::Butt,
                    t.text_muted,
                );
            }
        }
        shape
    })
    .w_full()
    .h(height)
}

fn draw_horizontal(t: ThemeTokens, data: Rc<Chart>, sel: Selection, height: f32) -> El {
    let sel = sanitize_selection(sel, data.labels.len(), data.series.len());
    canvas_with(move |[w, h], _| {
        let mut shape = Shape::new().view_box(w, h);
        let count = data.labels.len();
        if count == 0 || w <= 0.0 || h <= 0.0 {
            return shape;
        }
        let (lo, hi) = data.bounds();
        let x = |v: f64| 4. + (w - 8.) * ((v - lo) / (hi - lo)) as f32;
        let step = h / count as f32;
        let y = |i: usize| (i as f32 + 0.5) * step;
        if let Some(i) = sel.index {
            shape = shape.rounded_rect(
                [0., step * i as f32 + 1., w, (step - 2.).max(1.)],
                6.,
                t.accent.alpha(if t.dark { 0.12 } else { 0.065 }),
            );
        }
        for i in 0..=4 {
            let px = 4. + (w - 8.) * i as f32 / 4.;
            shape = shape.rect([px, 0., 1., h], t.border_muted);
        }
        shape = shape.rect([x(0.), 0., 1., h], t.border_strong);
        let hidden_count = sel.hidden.count_ones() as usize;
        let visible = data.series.len().saturating_sub(hidden_count).max(1);
        let bar = (step * 0.68 / visible as f32).min(24.);
        for (slot, (j, series)) in data
            .series
            .iter()
            .enumerate()
            .filter(|(j, _)| sel.hidden & series_hidden_bit(*j) == 0)
            .enumerate()
        {
            let ink = series_color(t.dark, j);
            for (i, &v) in series.values.iter().enumerate() {
                let top = y(i) - bar * visible as f32 / 2. + bar * slot as f32;
                let fill = if sel.index.is_some_and(|p| p != i) {
                    ink.alpha(0.63)
                } else {
                    ink
                };
                shape = shape.rounded_rect(
                    [
                        x(v).min(x(0.)),
                        top + bar * 0.05,
                        (x(v) - x(0.)).abs(),
                        bar * 0.9,
                    ],
                    (bar / 5.).min(4.),
                    fill,
                );
            }
        }
        if let Some(target) = data.target {
            let px = x(target);
            for top in (0..h as usize).step_by(9) {
                shape = shape.line(
                    [px, top as f32],
                    [px, (top as f32 + 5.).min(h)],
                    1.5,
                    LineCap::Butt,
                    t.text_muted,
                );
            }
        }
        shape
    })
    .w_full()
    .h(height)
}

fn plot_horizontal(
    t: &ThemeTokens,
    data: Rc<Chart>,
    sel: Selection,
    key: &str,
    height: f32,
    expanded: bool,
) -> El {
    let count = data.labels.len();
    let sel = sanitize_selection(sel, count, data.series.len());
    let current = sel.index.unwrap_or_else(|| count.saturating_sub(1));
    let point = move |y: f32, h: f32| {
        if count == 0 || h <= 0.0 {
            0
        } else {
            ((y / h * count as f32) as usize).min(count - 1)
        }
    };
    let hover = key.to_owned();
    let press = hover.clone();
    let arrows = hover.clone();
    let title_prefix = if data.title.trim().is_empty() {
        "Chart"
    } else {
        data.title.as_str()
    };
    let current_label = data.labels.get(current).map_or("", String::as_str);
    let label = format!("{title_prefix}, {current_label}");
    let plot_key = if expanded {
        "chart-preview-plot".into()
    } else {
        format!("{key}:plot")
    };
    draw_horizontal(*t, data, sel, height)
        .key(plot_key)
        .role("button")
        .label(label)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .on_pointer_move_local(move |s: &mut AppState, p, tx| {
            if count == 0
                || !s.chat_ui.charts.update(&hover, |v| {
                    if !v.pinned {
                        v.index = Some(point(p.y, p.h));
                    }
                })
            {
                tx.live_only();
            }
        })
        .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
            if count == 0 {
                return;
            }
            let i = tx.press_point().map(|p| point(p.y, p.h)).unwrap_or(current);
            s.chat_ui.charts.update(&press, |v| {
                v.pinned = !v.pinned || v.index != Some(i);
                v.index = Some(i);
            });
        })
        .on_key(move |s: &mut AppState, e, _| {
            if e.key == Key::Escape && !expanded {
                return s.chat_ui.charts.update(&arrows, |v| {
                    v.index = None;
                    v.pinned = false;
                });
            }
            if count == 0 {
                return false;
            }
            let i = match e.key {
                Key::Up | Key::Left => current.saturating_sub(1),
                Key::Down | Key::Right => (current + 1).min(count - 1),
                Key::Home => 0,
                Key::End => count - 1,
                _ => return false,
            };
            s.chat_ui.charts.update(&arrows, |v| v.index = Some(i));
            true
        })
}

fn plot(
    t: &ThemeTokens,
    data: Rc<Chart>,
    sel: Selection,
    key: &str,
    height: f32,
    expanded: bool,
) -> El {
    let count = data.labels.len();
    let sel = sanitize_selection(sel, count, data.series.len());
    let current = sel.index.unwrap_or_else(|| count.saturating_sub(1));
    let point = move |x: f32, w: f32| {
        if count == 0 || w <= 0.0 {
            0
        } else {
            ((x / w * count as f32) as usize).min(count - 1)
        }
    };
    let hover = key.to_owned();
    let press = hover.clone();
    let arrows = hover.clone();
    let describe = data
        .series
        .iter()
        .enumerate()
        .filter(|(j, _)| sel.hidden & series_hidden_bit(*j) == 0)
        .filter_map(|(_, s)| {
            s.values
                .get(current)
                .map(|v| format!("{} {} {}", s.name, v, data.unit))
        })
        .collect::<Vec<_>>()
        .join(", ");
    let current_label = data.labels.get(current).map_or("", String::as_str);
    let title_prefix = if data.title.trim().is_empty() {
        "Chart"
    } else {
        data.title.as_str()
    };
    let label = format!("{title_prefix}, {current_label}, {describe}");
    let plot_key = if expanded {
        "chart-preview-plot".into()
    } else {
        format!("{key}:plot")
    };
    draw(*t, data, sel, height)
        .key(plot_key)
        .role("button")
        .label(label)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .on_pointer_move_local(move |s: &mut AppState, p, tx| {
            if count == 0
                || !s.chat_ui.charts.update(&hover, |v| {
                    if !v.pinned {
                        v.index = Some(point(p.x, p.w))
                    }
                })
            {
                tx.live_only();
            }
        })
        .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
            if count == 0 {
                return;
            }
            let i = tx.press_point().map(|p| point(p.x, p.w)).unwrap_or(current);
            s.chat_ui.charts.update(&press, |v| {
                v.pinned = !v.pinned || v.index != Some(i);
                v.index = Some(i);
            });
        })
        .on_key(move |s: &mut AppState, e, _| {
            if e.key == Key::Escape && !expanded {
                return s.chat_ui.charts.update(&arrows, |v| {
                    v.index = None;
                    v.pinned = false;
                });
            }
            if count == 0 {
                return false;
            }
            let i = match e.key {
                Key::Left => current.saturating_sub(1),
                Key::Right => (current + 1).min(count - 1),
                Key::Home => 0,
                Key::End => count - 1,
                _ => return false,
            };
            s.chat_ui.charts.update(&arrows, |v| v.index = Some(i));
            true
        })
}

pub(super) fn view(
    t: &ThemeTokens,
    data: Rc<Chart>,
    key: &str,
    ui: &Charts,
    expanded_height: Option<f32>,
) -> El {
    let count = data.labels.len();
    let n = data.series.len();
    let sel = sanitize_selection(ui.get(key), count, n);
    let kind = sel.kind.unwrap_or(data.kind);
    let index = sel.index.unwrap_or_else(|| count.saturating_sub(1));
    let expanded = expanded_height.is_some();
    let is_horizontal = kind == Kind::HorizontalBar;
    let height = expanded_height.unwrap_or_else(|| {
        if is_horizontal {
            (count as f32 * 30.0).clamp(120.0, 420.0)
        } else {
            200.
        }
    });
    let mut header = row().w_full().items_center().gap(3.);
    if data.title.trim().is_empty() {
        header = header.child(el().grow(1.).min_w(0.));
    } else {
        header = header.child(
            text(data.title.clone())
                .font(t.title_sm)
                .color(t.text_base)
                .grow(1.)
                .min_w(0.)
                .truncate()
                .role("heading"),
        );
    }
    let mut kind_options: Vec<(&'static str, Kind)> = vec![
        ("Bars", Kind::Bar),
        ("Horizontal", Kind::HorizontalBar),
        ("Line", Kind::Line),
        ("Area", Kind::Area),
    ];
    if n > 1 || data.kind == Kind::Stacked {
        kind_options.insert(1, ("Stacked", Kind::Stacked));
    }
    let current = kind_options
        .iter()
        .find(|(_, option)| *option == kind)
        .map_or("Bars", |(name, _)| *name);
    let toggle_key = key.to_owned();
    header = header.child(
        button(t, &format!("Chart type: {current}"), sel.choosing)
            .help("Change chart type")
            .expanded(sel.choosing)
            .child(text(current).font(t.ui_small).color(t.text_muted))
            .child(
                icon(&base::icons::CHEVRON_DOWN, 10.)
                    .color(t.text_faint)
                    .a11y_hidden(),
            )
            .on_press(move |s: &mut AppState| {
                s.chat_ui
                    .charts
                    .update(&toggle_key, |v| v.choosing = !v.choosing);
            }),
    );
    if !expanded {
        header = header.child(expand_button(t, key, data.clone()));
    }
    let choices = sel.choosing.then(|| {
        let mut choices = row()
            .w_full()
            .items_center()
            .justify_end()
            .flex_wrap()
            .gap(3.);
        for (name, option) in kind_options {
            let key = key.to_owned();
            choices = choices.child(
                button(t, name, kind == option)
                    .child(text(name).font(t.ui_small).color(if kind == option {
                        t.text_base
                    } else {
                        t.text_muted
                    }))
                    .on_press(move |s: &mut AppState| {
                        s.chat_ui.charts.update(&key, |v| {
                            v.kind = Some(option);
                            v.choosing = false;
                        });
                    }),
            );
        }
        choices
    });
    let mut legend = row().w_full().items_center().flex_wrap().gap(5.);
    let status = format!(
        "{}{}",
        if sel.pinned { "Pinned · " } else { "" },
        data.labels.get(index).map_or("", String::as_str)
    );
    legend = legend.child(text(status).font(t.ui_small).color(t.text_base).pr(5.));
    for (j, series) in data.series.iter().enumerate() {
        let bit = series_hidden_bit(j);
        let hidden = bit != 0 && sel.hidden & bit != 0;
        let ink = if hidden {
            t.text_faint
        } else {
            series_color(t.dark, j)
        };
        let caption = match (!hidden).then(|| series.values.get(index)).flatten() {
            Some(v) => format!("{}  {v}", series.name),
            None => series.name.clone(),
        };
        let item = row()
            .items_center()
            .gap(6.)
            .child(el().size(9., 9.).radius(3.).fill(ink))
            .child(text(caption).font(t.ui_small).color(if hidden {
                t.text_muted
            } else {
                t.text_base
            }));
        legend = legend.child(if n > 1 && bit != 0 {
            let key = key.to_owned();
            let name = format!("{} {}", if hidden { "Show" } else { "Hide" }, series.name);
            button(t, &name, !hidden)
                .child(item)
                .on_press(move |s: &mut AppState| {
                    s.chat_ui.charts.update(&key, |v| {
                        let current_hidden = sanitize_selection(*v, count, n).hidden;
                        let next = current_hidden ^ bit;
                        if (next.count_ones() as usize) < n {
                            v.hidden = next;
                        }
                    });
                })
        } else {
            item
        });
    }
    if let Some(target) = data.target {
        legend = legend.child(
            text(format!("– –  Target {target}"))
                .font(t.ui_small)
                .color(t.text_muted)
                .px(6.),
        );
    }
    // Named next to the numbers it belongs to: above the value axis, or under a sideways one.
    let unit = (!data.unit.trim().is_empty()).then(|| {
        text(data.unit.trim().to_owned())
            .font(t.caption)
            .color(t.text_muted)
            .truncate()
    });
    let (lo, hi) = if kind == Kind::Stacked {
        stacked_bounds(&data, sel.hidden)
    } else {
        data.bounds()
    };
    let graph = if is_horizontal {
        let max_chars = data
            .labels
            .iter()
            .map(|l| l.chars().count())
            .max()
            .unwrap_or(6);
        let label_col_w = (max_chars as f32 * 6.5 + 12.0).clamp(64.0, 160.0);
        let mut cat_axis = col().w(label_col_w).h(height).min_w(0.);
        for (i, cat) in data.labels.iter().enumerate() {
            cat_axis = cat_axis.child(
                row()
                    .w_full()
                    .grow(1.)
                    .min_h(0.)
                    .items_center()
                    .justify_end()
                    .child(
                        text(cat.clone())
                            .font(t.caption)
                            .color(if i == index {
                                t.text_base
                            } else {
                                t.text_muted
                            })
                            .truncate(),
                    ),
            );
        }
        let mut x_ticks = row().w_full().items_center().justify_between();
        for i in 0..=4 {
            x_ticks = x_ticks.child(
                text(tick(lo + (hi - lo) * i as f64 / 4.))
                    .font(t.caption)
                    .color(t.text_muted),
            );
        }
        row().w_full().items_start().gap(10.).child(cat_axis).child(
            col()
                .grow(1.)
                .min_w(0.)
                .w(0.)
                .gap(4.)
                .child(plot_horizontal(t, data, sel, key, height, expanded))
                .child(x_ticks)
                .children(unit.map(|unit| row().w_full().justify_center().child(unit))),
        )
    } else {
        let mut axis = col().w(54.).h(height).items_end().justify_between();
        for i in (0..=4).rev() {
            axis = axis.child(
                text(tick(lo + (hi - lo) * i as f64 / 4.))
                    .font(t.caption)
                    .color(t.text_muted),
            );
        }
        let stride = count.div_ceil(if expanded { 12 } else { 8 }).max(1);
        let mut labels = row().w_full().items_center();
        for start in (0..count).step_by(stride) {
            let len = stride.min(count - start);
            let i = start + (len - 1) / 2;
            labels = labels.child(
                el().w_frac(len as f32 / count as f32)
                    .min_w(0.)
                    .center()
                    .child(
                        text(data.labels[i].clone())
                            .font(t.caption)
                            .color(if i == index {
                                t.text_base
                            } else {
                                t.text_muted
                            })
                            .truncate(),
                    ),
            );
        }
        let graph = row().w_full().gap(10.).child(axis).child(
            col()
                .grow(1.)
                .min_w(0.)
                .w(0.)
                .gap(4.)
                .child(plot(t, data, sel, key, height, expanded))
                .child(labels),
        );
        col().w_full().gap(6.).children(unit).child(graph)
    };
    // In the feed the pointer already explains itself; the keys are only worth a line where
    // there's room for one.
    let hint = if sel.pinned {
        Some("Click again to unpin")
    } else if !expanded {
        None
    } else if is_horizontal {
        Some("Hover or use ↑ ↓  ·  Click to pin")
    } else {
        Some("Hover or use ← →  ·  Click to pin")
    };
    let footer = hint.map(|hint| {
        row()
            .w_full()
            .justify_end()
            .child(text(hint).font(t.caption).color(t.text_muted))
    });
    col()
        .w_full()
        .min_w(0.)
        .gap(12.)
        .py(10.)
        .child(header)
        .children(choices)
        .child(legend)
        .child(graph)
        .children(footer)
        .transition(rune::Transition::none())
        .instant_changes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, KeyEvent, Runtime};

    fn settle(rt: &mut Runtime<AppState>) {
        for _ in 0..16 {
            rt.frame(1. / 60.);
        }
    }

    fn rect(rt: &Runtime<AppState>, label: &str) -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|e| !e.exiting && e.label.as_deref().is_some_and(|s| s.starts_with(label)))
            .unwrap_or_else(|| panic!("missing {label}"))
            .rect
    }

    fn click(rt: &mut Runtime<AppState>, label: &str) {
        let [x, y, w, h] = rect(rt, label);
        let (x, y) = (x + w / 2., y + h / 2.);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(rt);
    }

    #[test]
    fn inline_chart_is_interactive_in_feed_and_expanded_view() {
        let spec = serde_json::json!({
            "type":"chart","title":"Weekday orders","kind":"bar","unit":"orders","labels":["Mon","Tue","Wed"],
            "series":[{"name":"East","values":[1,2,4]},{"name":"West","values":[2,4,6]}],"target":3
        });
        let mut s = AppState::default();
        crate::scene_insights(&mut s);
        s.onboarding.completed = true;
        s.desktop_settings.reduce_motion = true;
        s.thread_runtime_by_id
            .get_mut("release-check")
            .unwrap()
            .replace_feed(vec![crate::demo_text(
                "chart",
                crate::state::FeedMessageRole::Assistant,
                &format!("```ui\n{spec}\n```"),
                1,
            )]);
        let mut rt = Runtime::new(s, crate::root_view, (1160., 900.), Env::new(false, 1.));
        rt.on_key = Some(crate::handle_key);
        rt.poll = Some(crate::poll_app);
        settle(&mut rt);
        let [x, y, w, h] = rect(&rt, "Weekday orders, Wed");
        assert!(w > 200. && h > 100., "{w} x {h}");
        rt.pointer_move(x + w * 0.1, y + h / 2.);
        settle(&mut rt);
        rect(&rt, "Weekday orders, Mon, East 1");
        click(&mut rt, "Weekday orders, Mon");
        rt.pointer_move(x + w * 0.9, y + h / 2.);
        settle(&mut rt);
        rect(&rt, "Weekday orders, Tue, East 2");
        assert!(rt.state.chat_ui.charts.entries[0].1.pinned);
        rt.key(KeyEvent::from(Key::Right));
        settle(&mut rt);
        rect(&rt, "Weekday orders, Wed, East 4");
        click(&mut rt, "Hide East");
        rect(&rt, "Weekday orders, Wed, West 6");
        // The type buttons stay out of the way until asked for.
        let has = |rt: &Runtime<AppState>, label: &str| {
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.label.as_deref() == Some(label))
        };
        assert!(!has(&rt, "Line"));
        click(&mut rt, "Chart type: Bars");
        click(&mut rt, "Line");
        assert!(!has(&rt, "Line") && has(&rt, "Chart type: Line"));
        assert_eq!(rt.state.chat_ui.charts.entries[0].1.kind, Some(Kind::Line));
        click(&mut rt, "Expand chart");
        assert!(rt.find("chart-preview-plot").is_some());
        let (x, y) = rt.find("image-preview-zoom-in").unwrap();
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(&mut rt);
        assert_eq!(
            rt.state.chat_ui.image_viewer.chart.as_ref().unwrap().zoom,
            125
        );
        rt.key(KeyEvent::from(Key::Escape));
        settle(&mut rt);
        assert!(!rt.state.chat_ui.image_viewer.is_open());
        rect(&rt, "Show East");
    }

    #[test]
    fn sanitize_selection_masks_hidden_bits_and_clamps_index() {
        let stale = Selection {
            index: Some(9),
            pinned: true,
            hidden: 0b1111_0101,
            kind: Some(Kind::Line),
            choosing: false,
        };
        assert_eq!(
            sanitize_selection(stale, 3, 2),
            Selection {
                index: Some(2),
                pinned: true,
                hidden: 0b0000_0001,
                kind: Some(Kind::Line),
                choosing: false,
            }
        );

        // All visible series hidden resets to 0.
        assert_eq!(
            sanitize_selection(
                Selection {
                    hidden: 0b1111_1111,
                    index: Some(0),
                    ..Default::default()
                },
                1,
                1
            )
            .hidden,
            0
        );
        assert_eq!(
            sanitize_selection(
                Selection {
                    hidden: 0b0000_0011,
                    ..Default::default()
                },
                2,
                2
            )
            .hidden,
            0
        );

        // Empty labels clear index; zero series clears hidden.
        let empty = sanitize_selection(stale, 0, 0);
        assert_eq!(empty.index, None);
        assert_eq!(empty.hidden, 0);

        // series_count >= u8::BITS never overflows shift.
        let eight_all = sanitize_selection(
            Selection {
                hidden: u8::MAX,
                index: Some(1),
                ..Default::default()
            },
            4,
            u8::BITS as usize,
        );
        assert_eq!(eight_all.hidden, 0);
        let wide = sanitize_selection(
            Selection {
                hidden: 0b1010_0101,
                index: Some(10),
                ..Default::default()
            },
            2,
            12,
        );
        assert_eq!(wide.hidden, 0b1010_0101);
        assert_eq!(wide.index, Some(1));
    }

    #[test]
    fn view_tolerates_stale_selection_and_empty_or_short_series() {
        let t = crate::theme::resolve_tokens(false, false, false);
        let mut ui = Charts::default();
        ui.update("k", |s| {
            s.index = Some(99);
            s.hidden = u8::MAX;
            s.pinned = true;
        });
        let empty_chart = Rc::new(Chart {
            title: "Empty".into(),
            kind: Kind::Bar,
            unit: "u".into(),
            labels: Vec::new(),
            series: Vec::new(),
            target: None,
        });
        let _ = view(&t, empty_chart, "k", &ui, None);

        let short_chart = Rc::new(Chart {
            title: "Short".into(),
            kind: Kind::Line,
            unit: "u".into(),
            labels: vec!["A".into(), "B".into()],
            series: vec![cowork_protocol::chart::Series {
                name: "S".into(),
                values: vec![1.0],
            }],
            target: None,
        });
        let _ = view(&t, short_chart, "k", &ui, Some(180.0));
    }
}
