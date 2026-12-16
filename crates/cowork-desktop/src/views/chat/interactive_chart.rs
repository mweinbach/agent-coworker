//! Native chart surfaces share interaction state between the feed and preview.
//! Real HTML visualizations share the same controls and expanded modal via `html_view`.
use std::{collections::VecDeque, rc::Rc};

use cowork_protocol::chart::{Chart, Kind, tick};
use rune::{Color, Cursor, El, Key, LineCap, Shape, canvas_with, col, el, oklch, row, text};
use rune_kit::{Kit, PreviewFrame, image_zoom};

use crate::{state::AppState, theme::ThemeTokens};

#[derive(Clone, Copy, Default, PartialEq)]
struct Selection {
    index: Option<usize>,
    pinned: bool,
    hidden: u8,
    kind: Option<Kind>,
}

#[derive(Clone, Default)]
pub(crate) struct Charts {
    entries: Rc<VecDeque<(String, Selection)>>,
    pub(super) revision: u64,
    pub(super) html: super::html_view::HtmlViews,
}

impl Charts {
    pub(crate) fn poll(&mut self, now: f64, expanded_key: Option<&str>, tx: &mut rune::Tx) -> bool {
        if !self.html.poll(now, expanded_key, tx) {
            return false;
        }
        self.revision = self.revision.wrapping_add(1);
        true
    }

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

#[derive(Clone)]
pub(super) enum Graphic {
    Chart(Rc<Chart>),
    Html(std::sync::Arc<super::html_view::HtmlArtifact>),
}

pub(super) struct Expanded {
    pub thread: String,
    pub key: String,
    data: Graphic,
    zoom: i32,
}

impl Expanded {
    pub fn overlay(&self, ui: &Charts, k: &Kit, t: &ThemeTokens, (w, h): (f32, f32)) -> El {
        let zoom = self.zoom as f32 / 100.;
        let (content, dialog_label) = match &self.data {
            Graphic::Chart(data) => {
                // Reflow categories so that the entire data range remains visible.
                let width = (w - 96.).clamp(240., 1152.) / zoom.max(1.);
                let height = ((h - 170.) / zoom.max(1.) - 182.).clamp(155., 620.);
                let chart = view(t, data.clone(), &self.key, ui, Some(height))
                    .w(width)
                    .scale(zoom);
                let frame = col()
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
                (frame, "Interactive chart")
            }
            Graphic::Html(artifact) => {
                // Fill the modal viewport with the same sandboxed WebView slot so live state
                // survives expand/collapse; zoom controls scale the WebView page directly.
                let width = (w - 72.).clamp(320., 1600.);
                let height = (h - 210.).clamp(240., 1200.);
                let frame = super::html_view::view(
                    t,
                    artifact.clone(),
                    &self.key,
                    ui,
                    Some([width, height]),
                )
                .w(width);
                (frame, "HTML visualization")
            }
        };
        PreviewFrame::new(content)
            .zoom(
                format!("{}%", self.zoom),
                |s: &mut AppState, tx| adjust_zoom(s, -25, tx),
                |s, tx| adjust_zoom(s, 0, tx),
                |s, tx| adjust_zoom(s, 25, tx),
            )
            .on_close(|s, _| {
                s.chat_ui.image_viewer.close();
                if s.chat_ui.charts.html.set_expanded(None) {
                    s.chat_ui.charts.revision = s.chat_ui.charts.revision.wrapping_add(1);
                }
            })
            .bar_fill(t.popover_bg)
            .build(k)
            // PreviewFrame normally consumes wheel events for its image zoom
            // handler. Let Rune route them to the viewport inside this modal.
            .on_wheel_any(|_, _| false)
            .role("dialog")
            .label(dialog_label)
            .fill(t.app_bg)
            .transition(rune::Transition::none())
            .instant_changes()
    }
}

fn adjust_zoom(s: &mut AppState, delta: i32, tx: &mut rune::Tx) {
    if let Some(preview) = &mut s.chat_ui.image_viewer.chart {
        preview.zoom = if delta == 0 {
            100
        } else {
            (preview.zoom + delta).clamp(50, 200)
        };
        if matches!(preview.data, Graphic::Html(_)) {
            s.chat_ui.charts.html.set_zoom(&preview.key, preview.zoom);
            tx.wake_after(std::time::Duration::ZERO);
        }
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

pub(super) fn expand_button(t: &ThemeTokens, key: &str, data: Graphic) -> El {
    let key = key.to_owned();
    let label = match data {
        Graphic::Chart(_) => "Expand chart",
        Graphic::Html(_) => "Expand visualization",
    };
    let is_html = matches!(data, Graphic::Html(_));
    button(t, label, false)
        .help(label)
        .child(text("Expand").font(t.ui_small).color(t.accent))
        .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
            let Some(thread) = s.route().active_thread_id.clone() else {
                return;
            };
            if is_html && s.chat_ui.charts.html.set_expanded(Some(key.clone())) {
                s.chat_ui.charts.revision = s.chat_ui.charts.revision.wrapping_add(1);
            }
            s.chat_ui.image_viewer.chart = Some(Expanded {
                thread,
                key: key.clone(),
                data: data.clone(),
                zoom: 100,
            });
            tx.focus(image_zoom::KEY, false);
        })
}

pub(super) fn button(t: &ThemeTokens, name: &str, active: bool) -> El {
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

fn draw(t: ThemeTokens, data: Rc<Chart>, sel: Selection, height: f32) -> El {
    canvas_with(move |[w, h], _| {
        let mut shape = Shape::new().view_box(w, h);
        let (lo, hi) = data.bounds();
        let y = |v: f64| 8. + (h - 16.) * ((hi - v) / (hi - lo)) as f32;
        let step = w / data.labels.len() as f32;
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
        let visible = data.series.len() - sel.hidden.count_ones() as usize;
        let bar = (step * 0.68 / visible as f32).min(68.);
        for (slot, (j, series)) in data
            .series
            .iter()
            .enumerate()
            .filter(|(j, _)| sel.hidden & (1 << j) == 0)
            .enumerate()
        {
            let ink = color(t.dark, j);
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
                Kind::Line => {
                    let points: Vec<_> = series
                        .values
                        .iter()
                        .enumerate()
                        .map(|(i, &v)| [x(i), y(v)])
                        .collect();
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

fn plot(
    t: &ThemeTokens,
    data: Rc<Chart>,
    sel: Selection,
    key: &str,
    height: f32,
    expanded: bool,
) -> El {
    let count = data.labels.len();
    let current = sel.index.unwrap_or(count - 1);
    let point = move |x: f32, w: f32| ((x / w * count as f32) as usize).min(count - 1);
    let hover = key.to_owned();
    let press = hover.clone();
    let arrows = hover.clone();
    let describe = data
        .series
        .iter()
        .enumerate()
        .filter(|(j, _)| sel.hidden & (1 << j) == 0)
        .map(|(_, s)| format!("{} {} {}", s.name, s.values[current], data.unit))
        .collect::<Vec<_>>()
        .join(", ");
    let label = format!("{}, {}, {describe}", data.title, data.labels[current]);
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
            if !s.chat_ui.charts.update(&hover, |v| {
                if !v.pinned {
                    v.index = Some(point(p.x, p.w))
                }
            }) {
                tx.live_only();
            }
        })
        .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
            let i = tx.press_point().map(|p| point(p.x, p.w)).unwrap_or(current);
            s.chat_ui.charts.update(&press, |v| {
                v.pinned = !v.pinned || v.index != Some(i);
                v.index = Some(i);
            });
        })
        .on_key(move |s: &mut AppState, e, _| {
            let i = match e.key {
                Key::Left => current.saturating_sub(1),
                Key::Right => (current + 1).min(count - 1),
                Key::Home => 0,
                Key::End => count - 1,
                Key::Escape if !expanded => {
                    return s.chat_ui.charts.update(&arrows, |v| {
                        v.index = None;
                        v.pinned = false;
                    });
                }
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
    let sel = ui.get(key);
    let kind = sel.kind.unwrap_or(data.kind);
    let count = data.labels.len();
    let index = sel.index.unwrap_or(count - 1);
    let expanded = expanded_height.is_some();
    let height = expanded_height.unwrap_or(200.);
    let mut header = row().w_full().items_center().gap(3.).child(
        text(data.title.clone())
            .font(t.title_sm)
            .color(t.text_base)
            .grow(1.)
            .min_w(0.)
            .truncate()
            .role("heading"),
    );
    for (name, option) in [("Bars", Kind::Bar), ("Line", Kind::Line)] {
        let key = key.to_owned();
        header = header.child(
            button(t, name, kind == option)
                .child(text(name).font(t.ui_small).color(if kind == option {
                    t.text_base
                } else {
                    t.text_muted
                }))
                .on_press(move |s: &mut AppState| {
                    s.chat_ui.charts.update(&key, |v| v.kind = Some(option));
                }),
        );
    }
    if !expanded {
        header = header.child(expand_button(t, key, Graphic::Chart(data.clone())));
    }
    let mut legend = row().w_full().items_center().flex_wrap().gap(5.);
    let status = format!(
        "{}{}",
        if sel.pinned { "Pinned · " } else { "" },
        data.labels[index]
    );
    legend = legend.child(text(status).font(t.ui_small).color(t.text_base).pr(5.));
    let n = data.series.len();
    for (j, series) in data.series.iter().enumerate() {
        let hidden = sel.hidden & (1 << j) != 0;
        let ink = if hidden {
            t.text_faint
        } else {
            color(t.dark, j)
        };
        let caption = if hidden {
            series.name.clone()
        } else {
            format!("{}  {}", series.name, series.values[index])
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
        legend = legend.child(if n > 1 {
            let key = key.to_owned();
            let name = format!("{} {}", if hidden { "Show" } else { "Hide" }, series.name);
            button(t, &name, !hidden)
                .child(item)
                .on_press(move |s: &mut AppState| {
                    s.chat_ui.charts.update(&key, |v| {
                        let next = v.hidden ^ (1 << j);
                        if next.count_ones() < n as u32 {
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
    let unit = data.unit.clone();
    let (lo, hi) = data.bounds();
    let mut axis = col().w(54.).h(height).items_end().justify_between();
    for i in (0..=4).rev() {
        axis = axis.child(
            text(tick(lo + (hi - lo) * i as f64 / 4.))
                .font(t.caption)
                .color(t.text_muted),
        );
    }
    let stride = count.div_ceil(if expanded { 12 } else { 8 });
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
    let footer = row()
        .w_full()
        .items_center()
        .gap(8.)
        .child(
            text(unit)
                .font(t.ui_small)
                .color(t.text_base)
                .grow(1.)
                .min_w(0.)
                .truncate(),
        )
        .child(
            text(if sel.pinned {
                "Click again to unpin"
            } else {
                "Hover or use ← →  ·  Click to pin"
            })
            .font(t.caption)
            .color(t.text_muted),
        );
    col()
        .w_full()
        .min_w(0.)
        .gap(12.)
        .py(10.)
        .child(header)
        .child(legend)
        .child(graph)
        .child(footer)
        .transition(rune::Transition::none())
        .instant_changes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, KeyEvent, Runtime};
    use sha2::{Digest, Sha256};
    use std::fs;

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
    fn saved_chart_is_interactive_in_feed_and_expanded_view() {
        let dir = tempfile::tempdir().unwrap();
        let data: Chart = serde_json::from_value(serde_json::json!({
            "title":"Weekday orders","kind":"bar","unit":"orders","labels":["Mon","Tue","Wed"],
            "series":[{"name":"East","values":[1,2,4]},{"name":"West","values":[2,4,6]}],"target":3
        }))
        .unwrap();
        let payload = data.data_element();
        let id = hex::encode(Sha256::digest(payload.as_bytes()));
        let path = dir.path().join(cowork_protocol::chart::path(&id).unwrap());
        fs::create_dir(path.parent().unwrap()).unwrap();
        fs::write(path, payload).unwrap();
        let mut s = AppState::default();
        crate::scene_insights(&mut s);
        s.onboarding.completed = true;
        s.desktop_settings.reduce_motion = true;
        s.workspaces
            .iter_mut()
            .find(|w| w.id == "ws-demo")
            .unwrap()
            .path = dir.path().to_string_lossy().into();
        s.thread_runtime_by_id
            .get_mut("release-check")
            .unwrap()
            .replace_feed(vec![crate::demo_text(
                "chart",
                crate::state::FeedMessageRole::Assistant,
                &format!("[## visualization {id}]"),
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
        click(&mut rt, "Line");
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
}
