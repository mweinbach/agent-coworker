//! Charts and pictures on the grid: choosing, moving, resizing, and changing them.

use cowork_office::sheets::chart_data::{block_around, range_of};
use cowork_office::sheets::charts::{Chart, PlotKind};
use cowork_office::sheets::layout::drawing_rect;
use cowork_office::sheets::model::{Area, Drawing, DrawingKind, MAX_COLS, MAX_ROWS};
use rune::{Cursor, El, Key, KeyEvent, Phase, TextEdit, Tx, el, icon, row, text};
use rune_kit::{ControlSize, Kit, TextInput};
use serde_json::{Value, json};

use super::grid::{Geometry, Pane};
use super::{
    Change, Drag, INPUT, Menu, SheetView, change, clips, commit, icons, rgb, view, view_mut,
};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{self, FilledInput, ToolbarButton, icons as base_icons};
use crate::views::shell::icons as shell_icons;

pub(super) const KIND: &str = "sheet-chart-kind";
const TITLE: &str = "sheet-chart-title";
const RANGE: &str = "sheet-chart-range";
/// Points that an arrow key moves a chart by.
const STEP: f64 = 10.0;
/// The smallest side of a drawing, in points.
const SMALLEST: f64 = 24.0;
/// The size of a new chart, in points.
const NEW_SIZE: (f64, f64) = (360.0, 216.0);
const GRIP: f32 = 9.0;
const CARD_HEIGHT: f32 = 44.0;

/// The types of chart, by the names of the operations, with those for people.
pub(super) const KINDS: [(&str, &str); 7] = [
    ("column", "Column"),
    ("bar", "Bar"),
    ("line", "Line"),
    ("area", "Area"),
    ("pie", "Pie"),
    ("doughnut", "Doughnut"),
    ("scatter", "Scatter"),
];

/// The chosen chart or picture.
pub(super) struct Picked {
    pub index: usize,
    title: TextEdit,
    range: TextEdit,
}

/// The part of a frame that is dragged: which of its sides move along. All of it moves without one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Grip {
    x: i8,
    y: i8,
}

const WHOLE: Grip = Grip { x: 0, y: 0 };

/// Left, top, width, and height in points of the sheet.
pub(super) type Frame = (f64, f64, f64, f64);

impl Grip {
    fn all() -> impl Iterator<Item = Self> {
        let sides = (-1..=1).flat_map(|y| (-1..=1).map(move |x| Self { x, y }));
        sides.filter(|g| *g != WHOLE)
    }

    fn name(self) -> &'static str {
        match (self.x, self.y) {
            (-1, -1) => "top left corner",
            (0, -1) => "top edge",
            (1, -1) => "top right corner",
            (-1, 0) => "left edge",
            (1, 0) => "right edge",
            (-1, 1) => "bottom left corner",
            (0, 1) => "bottom edge",
            _ => "bottom right corner",
        }
    }

    fn cursor(self) -> Cursor {
        match (self.x, self.y) {
            (0, 0) => Cursor::Move,
            (_, 0) => Cursor::ResizeEw,
            (0, _) => Cursor::ResizeNs,
            (x, y) if x == y => Cursor::ResizeNwse,
            _ => Cursor::ResizeNesw,
        }
    }

    /// The frame after this part of it was dragged.
    fn drag(self, (x, y, w, h): Frame, (dx, dy): (f64, f64), keeps_shape: bool) -> Frame {
        if self == WHOLE {
            return ((x + dx).max(0.0), (y + dy).max(0.0), w, h);
        }
        let along = |side: i8, start: f64, size: f64, by: f64| match side {
            // The far side stays where it is.
            -1 => {
                let new = (start + by).clamp(0.0, (start + size - SMALLEST).max(0.0));
                (new, start + size - new)
            }
            1 => (start, (size + by).max(SMALLEST)),
            _ => (start, size),
        };
        let (mut new_x, mut new_w) = along(self.x, x, w, dx);
        let (mut new_y, mut new_h) = along(self.y, y, h, dy);
        if keeps_shape && self.x != 0 && self.y != 0 && w > 0.0 && h > 0.0 {
            let mut scale = (new_w / w).max(new_h / h);
            if self.x < 0 {
                scale = scale.min((x + w) / w);
            }
            if self.y < 0 {
                scale = scale.min((y + h) / h);
            }
            (new_w, new_h) = (w * scale, h * scale);
            if self.x < 0 {
                new_x = x + w - new_w;
            }
            if self.y < 0 {
                new_y = y + h - new_h;
            }
        }
        (new_x, new_y, new_w, new_h)
    }
}

fn kind_of(chart: &Chart) -> Option<&'static str> {
    let [plot] = chart.plots.as_slice() else {
        return None;
    };
    Some(match plot.kind {
        PlotKind::Column(_) => "column",
        PlotKind::Bar(_) => "bar",
        PlotKind::Line(_) => "line",
        PlotKind::Area(_) => "area",
        PlotKind::Pie(0.0) => "pie",
        PlotKind::Pie(_) => "doughnut",
        PlotKind::Scatter(_) => "scatter",
    })
}

fn chart_of(drawing: &Drawing) -> Option<&Chart> {
    match &drawing.kind {
        DrawingKind::Chart(chart) => Some(chart),
        _ => None,
    }
}

/// What to call a drawing.
fn title_of(drawing: &Drawing) -> String {
    let (what, title) = match &drawing.kind {
        DrawingKind::Chart(chart) => ("Chart", chart.title.as_str()),
        DrawingKind::Picture { .. } => ("Picture", drawing.name.as_str()),
        DrawingKind::Shape { text, .. } => ("Shape", text.as_str()),
        DrawingKind::Other(_) => ("Drawing", drawing.name.as_str()),
    };
    if title.is_empty() {
        what.to_owned()
    } else {
        format!("{what}: {title}")
    }
}

fn round(points: f64) -> f64 {
    (points * 100.0).round() / 100.0
}

fn field(content: &str) -> TextEdit {
    TextEdit::new(content.to_owned())
}

impl SheetView {
    pub(super) fn frame(&self, index: usize) -> Option<Frame> {
        let drawing = self.sheet().drawings.get(index)?;
        Some(drawing_rect(self.canvas.metrics(), &drawing.anchor))
    }

    fn picked_drawing(&self) -> Option<&Drawing> {
        self.sheet().drawings.get(self.picked.as_ref()?.index)
    }

    /// What the chosen drawing is, for the place where the address of a cell stands.
    pub(super) fn picked_what(&self) -> Option<&'static str> {
        Some(match self.picked_drawing()?.kind {
            DrawingKind::Chart(_) => "Chart",
            DrawingKind::Picture { .. } => "Picture",
            DrawingKind::Shape { .. } => "Shape",
            DrawingKind::Other(_) => "Drawing",
        })
    }

    fn shown_range(&self, chart: &Chart) -> String {
        range_of(&self.book, &self.sheet().name, chart).unwrap_or_default()
    }

    pub(super) fn pick(&mut self, index: usize) {
        self.revision += 1;
        let Some(drawing) = self.sheet().drawings.get(index) else {
            self.unpick();
            return;
        };
        let chart = chart_of(drawing);
        self.picked = Some(Picked {
            index,
            title: field(chart.map_or("", |c| &c.title)),
            range: field(&chart.map(|c| self.shown_range(c)).unwrap_or_default()),
        });
        if self.is_ready() {
            self.show_value();
        }
    }

    pub(super) fn unpick(&mut self) {
        if self.picked.take().is_some() && self.is_ready() {
            self.show_value();
        }
    }

    /// Keeps the drawing with this name chosen after a change to the file.
    pub(super) fn pick_again(&mut self, kept: Option<(usize, String)>) {
        let same = kept.filter(|(index, name)| {
            let drawing = self.sheet().drawings.get(*index);
            drawing.is_some_and(|d| d.name == *name)
        });
        match same {
            Some((index, _)) => self.pick(index),
            None => self.unpick(),
        }
    }

    /// The chosen drawing, to find it again in a changed file.
    pub(super) fn picked_name(&self) -> Option<(usize, String)> {
        let index = self.picked.as_ref()?.index;
        Some((index, self.sheet().drawings.get(index)?.name.clone()))
    }

    /// Whether a title or range was typed that the chart does not have yet.
    pub(super) fn has_typed_chart(&self) -> bool {
        self.typed_chart().is_some()
    }

    fn typed_chart(&self) -> Option<Value> {
        let picked = self.picked.as_ref()?;
        let chart = chart_of(self.picked_drawing()?)?;
        let title = picked.title.text.trim();
        let range = picked.range.text.trim();
        let has_title = title != chart.title.trim();
        let has_range = !range.is_empty() && range != self.shown_range(chart);
        if !has_title && !has_range {
            return None;
        }
        let mut op = self.drawing_op("change_chart", picked.index)?;
        if has_title {
            op["title"] = if title.is_empty() {
                Value::Null
            } else {
                json!(title)
            };
        }
        if has_range {
            op["range"] = json!(range);
        }
        Some(op)
    }

    /// The start of an operation on a drawing, which says which one it is about.
    pub(super) fn drawing_op(&self, op: &str, index: usize) -> Option<Value> {
        let drawings = &self.sheet().drawings;
        let name = &drawings.get(index)?.name;
        let mut op = json!({"op": op, "sheet": self.sheet().name, "name": name});
        if drawings.iter().filter(|d| d.name == *name).count() > 1 {
            let before = drawings[..index].iter().filter(|d| d.name == *name);
            op["nth"] = json!(before.count() + 1);
        }
        Some(op)
    }

    /// A point of the sheet as a cell and how far it is from its corner, as operations name it.
    pub(super) fn spot_at(&self, x: f64, y: f64) -> (String, f64, f64) {
        let metrics = self.canvas.metrics();
        let row = metrics.row_at(y).min(MAX_ROWS - 1);
        let col = metrics.col_at(x).min(MAX_COLS - 1);
        let at = Area::cell(row, col).to_string();
        (at, round(x - metrics.x(col)), round(y - metrics.y(row)))
    }

    fn place_op(&self, index: usize, new: Frame) -> Option<Value> {
        let old = self.frame(index)?;
        let mut op = self.drawing_op("place_drawing", index)?;
        if (new.0, new.1) != (old.0, old.1) {
            let (at, dx, dy) = self.spot_at(new.0, new.1);
            op["at"] = json!(at);
            op["dx"] = json!(dx);
            op["dy"] = json!(dy);
        }
        if (new.2, new.3) != (old.2, old.3) {
            op["width"] = json!(round(new.2.max(5.0)));
            op["height"] = json!(round(new.3.max(5.0)));
        }
        Some(op)
    }

    /// Scrolls so that a drawing is in view, at least from its top left corner on.
    pub(super) fn reveal_drawing(&mut self, index: usize) {
        let Some((x, y, w, h)) = self.frame(index) else {
            return;
        };
        let metrics = self.canvas.metrics();
        let cell = |x: f64, y: f64| {
            (
                metrics.row_at(y).min(MAX_ROWS - 1),
                metrics.col_at(x).min(MAX_COLS - 1),
            )
        };
        let (first, last) = (cell(x, y), cell(x + w, y + h));
        self.reveal(last);
        self.reveal(first);
    }

    /// Where a drawing lies in a pane, while it is dragged as well.
    fn frame_in(&self, g: &Geometry, pane: &Pane, frame: Frame) -> Option<[f32; 4]> {
        let (x, y) = (
            (frame.0 * g.unit() - pane.from.0) as f32,
            (frame.1 * g.unit() - pane.from.1) as f32,
        );
        let (w, h) = ((frame.2 * g.unit()) as f32, (frame.3 * g.unit()) as f32);
        let is_in_view = x < pane.w && y < pane.h && x + w > 0.0 && y + h > 0.0;
        is_in_view.then_some([x, y, w, h])
    }

    /// The drawings of a pane as things to click and drag. The pixels under them show their content.
    pub(super) fn drawings_in(
        &self,
        g: &Geometry,
        pane: &Pane,
        number: usize,
        t: &ThemeTokens,
    ) -> Vec<El> {
        let mut parts = Vec::new();
        for (index, drawing) in self.sheet().drawings.iter().enumerate() {
            let Some([x, y, w, h]) = self
                .frame(index)
                .and_then(|frame| self.frame_in(g, pane, frame))
            else {
                continue;
            };
            let is_picked = self.picked.as_ref().is_some_and(|p| p.index == index);
            parts.push(
                el().key(format!("sheet-drawing-{index}-{number}"))
                    .role("button")
                    .label(title_of(drawing))
                    .checked(is_picked)
                    .absolute(x, y)
                    .size(w, h)
                    .cursor(if self.can_edit {
                        WHOLE.cursor()
                    } else {
                        Cursor::Default
                    })
                    .focusable(true)
                    .on_key_preview(move |s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
                        let is_press = ev.key == Key::Enter || ev.key == Key::Text(" ".into());
                        if is_press {
                            press(s, index, tx);
                        }
                        is_press
                    })
                    .on_drag(move |s: &mut AppState, d, tx| drag(s, index, WHOLE, d, tx))
                    .on_secondary_press_local(move |s: &mut AppState, p, tx| {
                        if press(s, index, tx)
                            && let Some(v) = view_mut(s)
                        {
                            v.menu = Some(Menu::Drawing {
                                x: p.window_x,
                                y: p.window_y,
                            });
                        }
                    }),
            );
        }
        let Some(index) = self.picked.as_ref().map(|p| p.index) else {
            return parts;
        };
        let Some(own) = self.frame(index) else {
            return parts;
        };
        let shown = match self.drag {
            Some(Drag::Drawing { now, .. }) => now,
            _ => own,
        };
        let Some([x, y, w, h]) = self.frame_in(g, pane, shown) else {
            return parts;
        };
        parts.push(
            el().key(format!("sheet-drawing-frame-{number}"))
                .absolute(x, y)
                .size(w, h)
                .outline(1.5, 0.0, t.accent)
                .inert(),
        );
        for grip in Grip::all().filter(|_| self.can_edit) {
            let at = |side: i8, start: f32, size: f32| {
                start + size * f32::from(side + 1) / 2.0 - GRIP / 2.0
            };
            parts.push(
                el().key(format!("sheet-grip-{}-{}-{number}", grip.x, grip.y))
                    .label(format!("Resize from the {}", grip.name()))
                    .absolute(at(grip.x, x, w), at(grip.y, y, h))
                    .size(GRIP, GRIP)
                    .radius(2.0)
                    .fill(rgb([255; 3]))
                    .outline(1.5, -1.5, t.accent)
                    .cursor(grip.cursor())
                    .on_drag(move |s: &mut AppState, d, tx| drag(s, index, grip, d, tx)),
            );
        }
        parts
    }

    /// The settings of the chosen drawing, next to it.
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
        let own = if chart.is_some() { 540.0 } else { 220.0 };
        let own = f32::min(own, width - 24.0).max(120.0);
        let mut card = row()
            .key("sheet-drawing-card")
            .role("toolbar")
            .label(if chart.is_some() {
                "Chart settings"
            } else {
                "Drawing settings"
            })
            .w(own)
            .h(CARD_HEIGHT)
            .px(layout::SPACE_SM)
            .gap(layout::SPACE_XS)
            .center_y();
        if let Some(chart) = chart {
            let kind = kind_of(chart);
            let name = KINDS.iter().find(|n| Some(n.0) == kind);
            let name = name.map_or("Combined", |n| n.1);
            card = card
                .child(
                    base::quiet_button(name)
                        .control_size(ControlSize::Small)
                        .expanded(self.menu == Some(Menu::ChartKind))
                        .label_with(move |font, ink| {
                            row()
                                .center_y()
                                .gap(layout::SPACE_XS)
                                .child(text(name).font(font).color(ink))
                                .child(icon(&base_icons::CHEVRON_DOWN, 14.0).color(ink))
                        })
                        .on_press(|s: &mut AppState| {
                            if commit(s)
                                && let Some(v) = view_mut(s)
                            {
                                v.menu = Some(Menu::ChartKind);
                            }
                        })
                        .build(k)
                        .key(KIND)
                        .help("Chart type"),
                )
                .child(self.card_field(TITLE, "Chart title", "No title", &picked.title, k, t))
                .child(self.card_field(RANGE, "Data range", "Several ranges", &picked.range, k, t));
        } else {
            card = card.child(
                text(title_of(drawing))
                    .font(t.ui_small)
                    .color(t.text_base)
                    .truncate()
                    .grow(1.0)
                    .shrink(),
            );
        }
        card = card.child(
            ToolbarButton::new(&shell_icons::TRASH, "Delete")
                .on_click_tx(|s: &mut AppState, tx: &mut Tx| {
                    delete(s);
                    tx.focus(INPUT, false);
                })
                .build(k, t)
                .key("sheet-drawing-delete"),
        );
        // Below the drawing, or above it when there is no room, or else over its end.
        let (below, above) = (y + h + 10.0, y - CARD_HEIGHT - 10.0);
        let last = height - CARD_HEIGHT - 16.0;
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

    fn card_field(
        &self,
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
                    Some(picked) if key == TITLE => &mut picked.title,
                    Some(picked) => &mut picked.range,
                    None => &mut s.preview_ui.retired_field,
                }
            })
            .on_submit(|s: &mut AppState, tx: &mut Tx| {
                if commit(s) {
                    tx.focus(INPUT, false);
                }
            });
        rune::col()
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
}

/// Chooses a drawing. False when a typed value cannot be used, which comes first.
fn press(s: &mut AppState, index: usize, tx: &mut Tx) -> bool {
    let is_known = view(s).is_some_and(|v| v.picked.as_ref().is_some_and(|p| p.index == index));
    let is_free = commit(s);
    if is_free && let Some(v) = view_mut(s) {
        v.menu = None;
        if !is_known {
            v.pick(index);
        }
    }
    tx.focus(INPUT, false);
    is_free
}

fn drag(s: &mut AppState, index: usize, grip: Grip, d: &mut rune::Drag, tx: &mut Tx) {
    match d.phase {
        Phase::Down => {
            if press(s, index, tx)
                && let Some(v) = view_mut(s).filter(|v| v.can_edit)
                && let Some(from) = v.frame(index)
            {
                v.drag = Some(Drag::Drawing { from, now: from });
            }
        }
        Phase::Move => {
            let Some(v) = view_mut(s) else { return };
            if let Some(Drag::Drawing { from, .. }) = v.drag {
                let unit = v.geometry().unit();
                let by = (f64::from(d.dx) / unit, f64::from(d.dy) / unit);
                let is_picture = v
                    .sheet()
                    .drawings
                    .get(index)
                    .is_some_and(|d| matches!(d.kind, DrawingKind::Picture { .. }));
                let now = grip.drag(from, by, is_picture);
                v.drag = Some(Drag::Drawing { from, now });
            }
        }
        Phase::Up => {
            let Some(v) = view_mut(s) else { return };
            let Some(Drag::Drawing { from, now }) = v.drag.take() else {
                return;
            };
            // A hand that is not quite still only chooses.
            let is_far = d.dx.abs().max(d.dy.abs()) > 2.0;
            if !d.cancelled() && is_far && now != from {
                place(s, now);
            }
        }
    }
    tx.settle();
}

fn place(s: &mut AppState, now: Frame) {
    let op = view(s).and_then(|v| v.place_op(v.picked.as_ref()?.index, now));
    if let Some(op) = op {
        change(s, Change::edit(vec![op]));
    }
}

/// Uses what was typed about the chosen chart. False when the change cannot be made.
pub(super) fn commit_chart(s: &mut AppState) -> bool {
    let op = view(s).and_then(SheetView::typed_chart);
    op.is_none_or(|op| change(s, Change::edit(vec![op])))
}

pub(super) fn set_kind(s: &mut AppState, kind: &str) {
    let op = view(s).and_then(|v| {
        let chart = chart_of(v.picked_drawing()?)?;
        if kind_of(chart) == Some(kind) {
            return None;
        }
        let mut op = v.drawing_op("change_chart", v.picked.as_ref()?.index)?;
        op["type"] = json!(kind);
        Some(op)
    });
    if let Some(op) = op {
        change(s, Change::edit(vec![op]));
    }
}

/// The type of the chosen chart.
pub(super) fn picked_kind(v: &SheetView) -> Option<&'static str> {
    kind_of(chart_of(v.picked_drawing()?)?)
}

pub(super) fn has_picked_chart(v: &SheetView) -> bool {
    v.picked_drawing().and_then(chart_of).is_some()
}

pub(super) fn delete(s: &mut AppState) {
    let op = view(s).and_then(|v| v.drawing_op("delete_drawing", v.picked.as_ref()?.index));
    if let Some(op) = op {
        if let Some(v) = view_mut(s) {
            v.unpick();
        }
        change(s, Change::edit(vec![op]));
    }
}

/// Makes a chart from the chosen cells, or from the filled cells around the only one.
pub(super) fn insert(s: &mut AppState, kind: &str) {
    if !commit(s) {
        return;
    }
    let Some(v) = view_mut(s) else { return };
    let mut area = v.area();
    let (row, col) = v.cursor;
    if v.sheet().merge_at(row, col).unwrap_or(Area::cell(row, col)) == area {
        area = block_around(v.sheet(), (row, col));
    }
    let used = v.sheet().used_area().unwrap_or_default();
    let shown = area.intersect(used).unwrap_or(area);
    let g = v.geometry();
    let metrics = v.canvas.metrics();
    // Beside the data, in the rows that are in view.
    let top = metrics.row_at(g.scrolled().1 / g.unit());
    let mut at = (
        shown.top.max(top),
        shown.right.saturating_add(2).min(MAX_COLS - 1),
    );
    let is_taken = |at: (u32, u32)| {
        let mut drawings = v.sheet().drawings.iter();
        drawings.any(|d| (d.anchor.from.row, d.anchor.from.col) == at)
    };
    while is_taken(at) && at.0 < MAX_ROWS - 3 {
        at = (at.0 + 2, (at.1 + 1).min(MAX_COLS - 1));
    }
    let op = json!({
        "op": "add_chart",
        "sheet": v.sheet().name,
        "type": kind,
        "range": area.to_string(),
        "at": Area::cell(at.0, at.1).to_string(),
        "width": NEW_SIZE.0,
        "height": NEW_SIZE.1,
    });
    let insert = Change {
        picks_new: true,
        ..Change::edit(vec![op])
    };
    change(s, insert);
}

/// Handles a key while a drawing is chosen. None leaves it to the cells. What would change them does
/// nothing, because the drawing hides which ones they are.
pub(super) fn handle(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> Option<bool> {
    let v = view_mut(s).filter(|v| v.is_ready())?;
    let index = v.picked.as_ref()?.index;
    let can_edit = v.can_edit;
    let is_command = ev.mods.cmd || ev.mods.ctrl;
    if is_command {
        match ev.key {
            // The field gets it and hands it on.
            _ if ev.is_command('v') && !ev.mods.shift => return Some(false),
            _ if ev.is_command('c') => clips::copy(s, false, tx),
            _ if ev.is_command('x') && can_edit => clips::copy(s, true, tx),
            _ if ev.is_command('d') && can_edit => clips::duplicate(s),
            _ => {
                let changes_cells = ev.key == Key::Enter
                    || ['v', 'x', 'd', 'r', 'b', 'i', 'u']
                        .iter()
                        .any(|c| ev.is_command(*c));
                return changes_cells.then_some(true);
            }
        }
        return Some(true);
    }
    let by = match ev.key {
        Key::Escape => {
            v.unpick();
            return Some(true);
        }
        Key::Tab => {
            let count = v.sheet().drawings.len();
            let step = if ev.mods.shift { count - 1 } else { 1 };
            let next = (index + step) % count.max(1);
            v.pick(next);
            v.reveal_drawing(next);
            return Some(true);
        }
        Key::PageUp | Key::PageDown | Key::Home => {
            v.unpick();
            return None;
        }
        _ if !can_edit => return Some(true),
        Key::Backspace | Key::Delete => {
            delete(s);
            return Some(true);
        }
        Key::Left => (-STEP, 0.0),
        Key::Right => (STEP, 0.0),
        Key::Up => (0.0, -STEP),
        Key::Down => (0.0, STEP),
        Key::Enter => {
            if has_picked_chart(v) {
                tx.focus(TITLE, false);
            }
            return Some(true);
        }
        _ => return Some(matches!(ev.key, Key::Text(_))),
    };
    let from = v.frame(index)?;
    let grip = if ev.mods.shift {
        Grip { x: 1, y: 1 }
    } else {
        WHOLE
    };
    place(s, grip.drag(from, by, false));
    Some(true)
}

/// The button that makes a chart.
pub(super) fn insert_button(v: &SheetView, k: &Kit, t: &ThemeTokens) -> El {
    ToolbarButton::new(&icons::CHART, "Insert chart")
        .open(v.menu == Some(Menu::Chart))
        .on_click(|s: &mut AppState| {
            if commit(s)
                && let Some(v) = view_mut(s)
            {
                v.menu = Some(Menu::Chart);
            }
        })
        .build(k, t)
        .key("sheet-chart")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_follow_the_dragged_part() {
        let from = (100.0, 50.0, 200.0, 100.0);
        let grip = |x, y| Grip { x, y };
        assert_eq!(
            WHOLE.drag(from, (-150.0, 5.0), false),
            (0.0, 55.0, 200.0, 100.0)
        );
        assert_eq!(
            grip(1, 1).drag(from, (10.0, 20.0), false),
            (100.0, 50.0, 210.0, 120.0)
        );
        assert_eq!(
            grip(-1, 0).drag(from, (30.0, 9.0), false),
            (130.0, 50.0, 170.0, 100.0)
        );
        assert_eq!(
            grip(-1, -1).drag(from, (500.0, 500.0), false),
            (276.0, 126.0, 24.0, 24.0)
        );
        assert_eq!(
            grip(0, -1).drag(from, (0.0, -80.0), false),
            (100.0, 0.0, 200.0, 150.0)
        );
        // A picture keeps its shape at the corners.
        assert_eq!(
            grip(1, 1).drag(from, (100.0, 0.0), true),
            (100.0, 50.0, 300.0, 150.0)
        );
        assert_eq!(
            grip(-1, -1).drag(from, (-100.0, 0.0), true),
            (0.0, 0.0, 300.0, 150.0)
        );
    }
}
