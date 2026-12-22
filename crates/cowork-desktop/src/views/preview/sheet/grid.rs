//! The cells, drawn in pieces that stay as they are while the sheet scrolls.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use cowork_office::sheets::edit::full_name;
use cowork_office::sheets::model::{Area, MAX_COLS, MAX_ROWS, col_name};
use rune::{Align, Cursor, El, Phase, Pixels, PointerEvent, Tx, WheelEvent, col, el, row, text};
use rune_kit::Kit;
use serde_json::json;

use super::{
    Change, Drag, INPUT, Menu, Mode, SheetView, change, commit, fill_to, rgb, select, view_mut,
};
use crate::state::AppState;
use crate::theme::ThemeTokens;

/// Screen points for each point on paper, as at 100% in other spreadsheet programs.
const UNIT: f64 = 4.0 / 3.0;
const HEADING_HEIGHT: f32 = 22.0;
/// Pixels of one piece.
const PIECE: (u32, u32) = (1024, 512);
/// How long one frame may spend on drawing pieces.
const FRAME_TIME: Duration = Duration::from_millis(8);
/// Empty rows and columns after the content, to type into.
const SPARE: (u32, u32) = (100, 12);
const ZOOM: std::ops::RangeInclusive<f64> = 0.5..=3.0;
const BAR: f32 = 10.0;
const HANDLE: f32 = 7.0;

struct Piece {
    pixels: Pixels,
    is_old: bool,
}

/// The drawn pieces of a sheet, by their place in it.
#[derive(Default)]
pub(super) struct Tiles {
    /// Pixels for each point on paper.
    scale: f64,
    pieces: HashMap<(i64, i64), Piece>,
}

impl Tiles {
    #[cfg(test)]
    pub fn count(&self) -> usize {
        self.pieces.len()
    }

    pub fn clear(&mut self) {
        self.pieces.clear();
    }

    /// Keeps the pieces on screen until new ones are drawn.
    pub fn mark_old(&mut self) {
        for piece in self.pieces.values_mut() {
            piece.is_old = true;
        }
    }
}

/// A part of the grid that scrolls on its own. Frozen rows and columns make up to four of them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Pane {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// The place in the sheet at the top left corner, in screen points.
    pub from: (f64, f64),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Geometry {
    /// Screen points for each point on paper.
    unit: f64,
    /// The size of the row and column headings.
    left: f32,
    top: f32,
    frozen: (f64, f64),
    /// The size of the whole sheet with some room after its content.
    whole: (f64, f64),
    scroll: (f64, f64),
    size: (f32, f32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hit {
    Corner,
    Row(u32),
    Column(u32),
    Cell(u32, u32),
}

impl Geometry {
    pub fn unit(&self) -> f64 {
        self.unit
    }

    pub fn size(&self) -> (f32, f32) {
        self.size
    }

    /// The width of the row headings and the height of the column headings.
    pub fn heading(&self) -> (f32, f32) {
        (self.left, self.top)
    }

    /// The first place that scrolls and is in view, in screen points.
    pub fn scrolled(&self) -> (f64, f64) {
        (self.frozen.0 + self.scroll.0, self.frozen.1 + self.scroll.1)
    }

    pub fn panes(&self) -> Vec<Pane> {
        let (w, h) = (self.size.0 - self.left, self.size.1 - self.top);
        let (fw, fh) = (self.frozen.0 as f32, self.frozen.1 as f32);
        let across = [
            (self.left + fw, w - fw, self.frozen.0 + self.scroll.0),
            (self.left, fw, 0.0),
        ];
        let down = [
            (self.top + fh, h - fh, self.frozen.1 + self.scroll.1),
            (self.top, fh, 0.0),
        ];
        let panes = down.into_iter().flat_map(|(y, h, from_y)| {
            across.map(|(x, w, from_x)| Pane {
                x,
                y,
                w,
                h,
                from: (from_x, from_y),
            })
        });
        panes.filter(|p| p.w > 0.5 && p.h > 0.5).collect()
    }

    /// The farthest the sheet can scroll.
    fn end(&self) -> (f64, f64) {
        let room = (
            f64::from(self.size.0 - self.left),
            f64::from(self.size.1 - self.top),
        );
        (
            (self.whole.0 - room.0).max(0.0),
            (self.whole.1 - room.1).max(0.0),
        )
    }

    /// The place in the sheet under a place in the grid, in screen points.
    fn place(&self, x: f32, y: f32) -> (f64, f64) {
        let along = |at: f32, start: f32, frozen: f64, scroll: f64| {
            let at = f64::from(at - start).max(0.0);
            if at < frozen { at } else { at + scroll }
        };
        (
            along(x, self.left, self.frozen.0, self.scroll.0),
            along(y, self.top, self.frozen.1, self.scroll.1),
        )
    }
}

impl SheetView {
    pub(super) fn geometry(&self) -> Geometry {
        let metrics = self.canvas.metrics();
        let sheet = self.sheet();
        let unit = self.zoom * UNIT;
        let size = if self.size[0] > 0.0 {
            (self.size[0], self.size[1])
        } else {
            (900.0, 600.0)
        };
        let used = sheet.stored_area().unwrap_or_default();
        let drawn = sheet.drawings.iter().map(|d| {
            let to = d.anchor.to.unwrap_or(d.anchor.from);
            (to.row, to.col)
        });
        let chosen = self.area();
        let mut last = drawn.fold((used.bottom, used.right), |a, b| {
            (a.0.max(b.0), a.1.max(b.1))
        });
        if self.can_edit {
            // Whole rows and columns do not make the sheet longer.
            let near = |to: u32, max: u32| if to == max - 1 { 0 } else { to };
            last.0 = last.0.max(near(chosen.bottom, MAX_ROWS)) + SPARE.0;
            last.1 = last.1.max(near(chosen.right, MAX_COLS)) + SPARE.1;
        }
        let last = (last.0.min(MAX_ROWS - 1), last.1.min(MAX_COLS - 1));
        let digits = (last.0 + 1).max(100).ilog10() as f32 + 1.0;
        let left = (digits * 7.0 + 16.0).ceil();
        let mut frozen = (
            metrics.x(sheet.freeze.1) * unit,
            metrics.y(sheet.freeze.0) * unit,
        );
        // Frozen cells that fill the pane would leave nothing to scroll.
        if frozen.0 > f64::from(size.0 - left) * 0.75 {
            frozen.0 = 0.0;
        }
        if frozen.1 > f64::from(size.1 - HEADING_HEIGHT) * 0.75 {
            frozen.1 = 0.0;
        }
        let whole = (metrics.x(last.1 + 1) * unit, metrics.y(last.0 + 1) * unit);
        let mut geometry = Geometry {
            unit,
            left,
            top: HEADING_HEIGHT,
            frozen,
            whole,
            scroll: (0.0, 0.0),
            size,
        };
        let end = geometry.end();
        geometry.scroll = (
            self.scroll[0].clamp(0.0, end.0),
            self.scroll[1].clamp(0.0, end.1),
        );
        geometry
    }

    pub(super) fn hit(&self, x: f32, y: f32) -> Hit {
        let g = self.geometry();
        let metrics = self.canvas.metrics();
        let (px, py) = g.place(x, y);
        let row = metrics.row_at(py / g.unit).min(MAX_ROWS - 1);
        let col = metrics.col_at(px / g.unit).min(MAX_COLS - 1);
        match (x < g.left, y < g.top) {
            (true, true) => Hit::Corner,
            (true, false) => Hit::Row(row),
            (false, true) => Hit::Column(col),
            (false, false) => Hit::Cell(row, col),
        }
    }

    /// Scrolls just far enough to show a cell.
    pub(super) fn reveal(&mut self, (row, col): (u32, u32)) {
        let g = self.geometry();
        let metrics = self.canvas.metrics();
        let freeze = self.sheet().freeze;
        let along = |scroll: f64, from: f64, to: f64, frozen: f64, room: f64| {
            let (from, to) = (from * g.unit - frozen, to * g.unit - frozen);
            if from < scroll {
                from
            } else if to > scroll + room {
                (to - room).min(from)
            } else {
                scroll
            }
        };
        let mut to = [g.scroll.0, g.scroll.1];
        if col < MAX_COLS - 1 && (col >= freeze.1 || g.frozen.0 == 0.0) {
            let room = f64::from(g.size.0 - g.left - BAR) - g.frozen.0;
            to[0] = along(to[0], metrics.x(col), metrics.x(col + 1), g.frozen.0, room);
        }
        if row < MAX_ROWS - 1 && (row >= freeze.0 || g.frozen.1 == 0.0) {
            let room = f64::from(g.size.1 - g.top - BAR) - g.frozen.1;
            to[1] = along(to[1], metrics.y(row), metrics.y(row + 1), g.frozen.1, room);
        }
        self.scroll = to;
        self.revision += 1;
    }

    /// The rows that fit into the grid.
    pub(super) fn page(&self) -> u32 {
        let g = self.geometry();
        let metrics = self.canvas.metrics();
        let top = (g.frozen.1 + g.scroll.1) / g.unit;
        let room = (f64::from(g.size.1 - g.top) - g.frozen.1) / g.unit;
        (metrics.row_at(top + room) - metrics.row_at(top)).max(2) - 1
    }

    pub(super) fn set_zoom(&mut self, zoom: f64) {
        let zoom = zoom.clamp(*ZOOM.start(), *ZOOM.end());
        let change = zoom / self.zoom;
        self.scroll = self.scroll.map(|s| s * change);
        self.zoom = zoom;
        self.revision += 1;
    }

    /// Draws the pieces in view that are missing. Returns whether it drew any, and whether all are
    /// there now.
    pub(super) fn draw(&mut self, screen_scale: f64, in_time: bool) -> (bool, bool) {
        if self.raw.is_some() {
            return (false, true);
        }
        let start = Instant::now();
        let g = self.geometry();
        let scale = g.unit * screen_scale;
        if (self.tiles.scale - scale).abs() > 1e-9 {
            self.tiles.scale = scale;
            self.tiles.clear();
        }
        let size = (f64::from(PIECE.0), f64::from(PIECE.1));
        let mut wanted = Vec::new();
        for pane in g.panes() {
            let index = |at: f64, size: f64| (at * screen_scale / size).floor() as i64;
            for y in index(pane.from.1, size.1)..=index(pane.from.1 + f64::from(pane.h), size.1) {
                for x in index(pane.from.0, size.0)..=index(pane.from.0 + f64::from(pane.w), size.0)
                {
                    if !wanted.contains(&(x, y)) {
                        wanted.push((x, y));
                    }
                }
            }
        }
        self.tiles.pieces.retain(|at, _| wanted.contains(at));
        let mut drew = false;
        for (x, y) in wanted {
            if self.tiles.pieces.get(&(x, y)).is_some_and(|p| !p.is_old) {
                continue;
            }
            if in_time && drew && start.elapsed() > FRAME_TIME {
                self.revision += 1;
                return (true, false);
            }
            let from = (x as f64 * size.0 / scale, y as f64 * size.1 / scale);
            let page = self
                .canvas
                .draw(from, (size.0 / scale, size.1 / scale), scale);
            // A sheet that cannot be drawn leaves its cells empty, which happens only without memory.
            let pixels = page.map_or_else(
                |_| Pixels::new(),
                |p| Pixels::from_rgba(p.width, p.height, p.rgba),
            );
            let piece = Piece {
                pixels,
                is_old: false,
            };
            self.tiles.pieces.insert((x, y), piece);
            drew = true;
        }
        self.revision += u64::from(drew);
        (drew, true)
    }

    /// Goes on scrolling while the pointer is held beyond an edge. False when it is not.
    pub(super) fn follow_pointer(&mut self) -> bool {
        let (Some((x, y)), Some(_)) = (self.beyond, self.drag) else {
            return false;
        };
        let g = self.geometry();
        let past = |at: f32, low: f32, high: f32| {
            let by = if at < low {
                at - low
            } else {
                (at - high).max(0.0)
            };
            f64::from(by.clamp(-60.0, 60.0)) * 0.4
        };
        let by = (past(x, g.left, g.size.0), past(y, g.top, g.size.1));
        if by == (0.0, 0.0) {
            return false;
        }
        self.scroll = [g.scroll.0 + by.0, g.scroll.1 + by.1];
        let inside = (
            x.clamp(g.left, g.size.0 - 1.0),
            y.clamp(g.top, g.size.1 - 1.0),
        );
        self.drag_to(inside);
        true
    }

    fn drag_to(&mut self, (x, y): (f32, f32)) {
        self.revision += 1;
        let (row, col) = match self.hit(x, y) {
            Hit::Cell(row, col) => (row, col),
            Hit::Row(row) => (row, 0),
            Hit::Column(col) => (0, col),
            Hit::Corner => (0, 0),
        };
        match self.drag {
            Some(Drag::Cells) => self.extend((row, col)),
            Some(Drag::Rows) => self.extend((row, MAX_COLS - 1)),
            Some(Drag::Columns) => self.extend((MAX_ROWS - 1, col)),
            Some(Drag::Reference) => {
                if let Some((_, from, _)) = &self.pointed {
                    self.point(*from, (row, col));
                }
            }
            Some(Drag::Fill { from, .. }) => {
                let own = self.area();
                // The direction that the pointer went farther in.
                let below = i64::from(row) - i64::from(own.bottom);
                let above = i64::from(own.top) - i64::from(row);
                let after = i64::from(col) - i64::from(own.right);
                let before = i64::from(own.left) - i64::from(col);
                let far = [below, above, after, before].into_iter().max().unwrap_or(0);
                let to = match far {
                    ..=0 => own,
                    n if n == below => Area { bottom: row, ..own },
                    n if n == above => Area { top: row, ..own },
                    n if n == after => Area { right: col, ..own },
                    _ => Area { left: col, ..own },
                };
                self.drag = Some(Drag::Fill { from, to });
            }
            _ => {}
        }
    }

    /// Whether a click on a cell puts its name into the formula instead of choosing it.
    pub(super) fn can_point(&self) -> bool {
        if self.mode == Mode::Ready || !self.input.text.starts_with('=') {
            return false;
        }
        let (start, end) = self.input.range();
        if self.pointed.as_ref().is_some_and(|p| p.0.end == end) {
            return true;
        }
        let before = self.input.text[..start].trim_end();
        before.ends_with([
            '=', '(', ',', ';', '+', '-', '*', '/', '^', '&', '<', '>', ':',
        ])
    }

    /// Puts the name of cells into the formula, in place of the last ones that were pointed at.
    pub(super) fn point(&mut self, from: select::Cell, to: select::Cell) {
        let name = select::area(self.sheet(), from, to).to_string();
        let end = self.input.range();
        let range = match &self.pointed {
            Some((range, ..)) if range.end == end.1 => range.clone(),
            _ => end.0..end.1,
        };
        let start = range.start;
        self.input.set_selection(range.start, range.end);
        self.input.insert(&name);
        self.pointed = Some((start..start + name.len(), from, to));
        self.revision += 1;
    }
}

fn overlap([x, y, w, h]: [f32; 4], [ox, oy, ow, oh]: [f32; 4]) -> bool {
    x < ox + ow && ox < x + w && y < oy + oh && oy < y + h
}

fn focus_input(tx: &mut Tx) {
    tx.focus(INPUT, false);
}

fn press(s: &mut AppState, d: &rune::Drag, tx: &mut Tx) {
    let Some(v) = view_mut(s) else { return };
    v.menu = None;
    v.hold_panel();
    let hit = v.hit(d.x, d.y);
    if let Hit::Cell(row, col) = hit
        && v.can_point()
    {
        v.drag = Some(Drag::Reference);
        v.point((row, col), (row, col));
        focus_input(tx);
        return;
    }
    if !commit(s) {
        focus_input(tx);
        return;
    }
    let Some(v) = view_mut(s) else { return };
    let extend = d.press_mods().shift;
    match hit {
        Hit::Corner => v.choose_all(),
        Hit::Row(row) => {
            v.drag = Some(Drag::Rows);
            let first = if extend { v.anchor.0 } else { row };
            v.choose((first, 0), (row, MAX_COLS - 1));
        }
        Hit::Column(col) => {
            v.drag = Some(Drag::Columns);
            let first = if extend { v.anchor.1 } else { col };
            v.choose((0, first), (MAX_ROWS - 1, col));
        }
        Hit::Cell(row, col) => {
            v.drag = Some(Drag::Cells);
            if extend {
                v.extend((row, col));
            } else {
                v.choose((row, col), (row, col));
            }
            if d.clicks == 2 && !extend && !v.asks_before_typing() {
                v.start_editing();
            }
        }
    }
    focus_input(tx);
}

fn drag(s: &mut AppState, d: &mut rune::Drag, tx: &mut Tx) {
    match d.phase {
        Phase::Down => press(s, d, tx),
        Phase::Move => {
            if let Some(v) = view_mut(s)
                && v.drag.is_some()
            {
                v.beyond = Some((d.x, d.y));
                v.drag_to((d.x, d.y));
                tx.wake_after(Duration::ZERO);
            }
        }
        Phase::Up => {
            if let Some(v) = view_mut(s) {
                v.drag = None;
                v.beyond = None;
                v.release_panel();
            }
        }
    }
    tx.settle();
}

fn drag_handle(s: &mut AppState, d: &mut rune::Drag, tx: &mut Tx) {
    let Some(v) = view_mut(s) else { return };
    match (d.phase, v.drag) {
        (Phase::Down, _) => {
            let area = v.area();
            let corner = v.corner(area).unwrap_or_default();
            v.drag = Some(Drag::Fill {
                from: (corner.0 - HANDLE / 2.0 + d.x, corner.1 - HANDLE / 2.0 + d.y),
                to: area,
            });
        }
        (Phase::Move, Some(Drag::Fill { from, .. })) => {
            let at = (from.0 + d.dx, from.1 + d.dy);
            v.beyond = Some(at);
            v.drag_to(at);
            tx.wake_after(Duration::ZERO);
        }
        (Phase::Up, Some(Drag::Fill { to, .. })) => {
            v.drag = None;
            v.beyond = None;
            if !d.cancelled() {
                fill_to(s, to);
            }
            focus_input(tx);
        }
        _ => {}
    }
    tx.settle();
}

/// Changes the width of a column, or of all chosen ones, or the height of rows.
fn drag_edge(s: &mut AppState, is_column: bool, index: u32, d: &mut rune::Drag, tx: &mut Tx) {
    let Some(v) = view_mut(s) else { return };
    let metrics = v.canvas.metrics();
    let unit = v.zoom * UNIT;
    let own = if is_column {
        metrics.x(index + 1) - metrics.x(index)
    } else {
        metrics.y(index + 1) - metrics.y(index)
    };
    let by = f64::from(if is_column { d.dx } else { d.dy }) / unit;
    let points = (own + by).clamp(3.0, 409.0 * if is_column { 3.0 } else { 1.0 }) as f32;
    let chosen = v.area();
    let (first, last) = if is_column && chosen.is_all_rows() && chosen.contains(0, index) {
        (chosen.left, chosen.right)
    } else if !is_column && chosen.is_all_cols() && chosen.contains(index, 0) {
        (chosen.top, chosen.bottom)
    } else {
        (index, index)
    };
    let sheet = &v.sheet().name;
    let op = if is_column {
        let area = Area {
            left: first,
            right: last,
            ..Area::new((0, 0), (MAX_ROWS - 1, 0))
        };
        let pixels = f64::from(points) / 0.75;
        let width = if d.clicks == 2 {
            json!("auto")
        } else {
            json!(((pixels - 5.0).max(0.0) / 7.0 * 100.0).round() / 100.0)
        };
        json!({"op": "columns", "columns": full_name(sheet, area), "width": width})
    } else {
        let height = if d.clicks == 2 {
            json!("auto")
        } else {
            json!((f64::from(points) * 4.0).round() / 4.0)
        };
        let area = Area {
            top: first,
            bottom: last,
            ..Area::new((0, 0), (0, MAX_COLS - 1))
        };
        json!({"op": "rows", "rows": full_name(sheet, area), "height": height})
    };
    match d.phase {
        Phase::Down | Phase::Move => {
            v.drag = Some(if is_column {
                Drag::Width { col: index, points }
            } else {
                Drag::Height { row: index, points }
            });
        }
        Phase::Up => {
            v.drag = None;
            if !d.cancelled() && (d.clicks == 2 || by.abs() * unit > 1.0) && commit(s) {
                change(s, Change::edit(vec![op]));
            }
            focus_input(tx);
        }
    }
    tx.settle();
}

fn wheel(s: &mut AppState, e: WheelEvent, tx: &mut Tx) -> bool {
    let Some(v) = view_mut(s) else { return false };
    if e.mods.cmd || e.mods.ctrl {
        v.set_zoom(v.zoom * (1.0 + f64::from(e.dy) * 0.005));
    } else {
        let g = v.geometry();
        let (dx, dy) = if e.mods.shift && e.dx == 0.0 {
            (e.dy, 0.0)
        } else {
            (e.dx, e.dy)
        };
        let end = g.end();
        v.scroll = [
            (g.scroll.0 - f64::from(dx)).clamp(0.0, end.0),
            (g.scroll.1 - f64::from(dy)).clamp(0.0, end.1),
        ];
    }
    tx.settle();
    tx.wake_after(Duration::ZERO);
    true
}

fn right_click(s: &mut AppState, p: PointerEvent, tx: &mut Tx) {
    if !commit(s) {
        return;
    }
    let Some(v) = view_mut(s) else { return };
    let area = v.area();
    match v.hit(p.x, p.y) {
        Hit::Corner => v.choose_all(),
        Hit::Row(row) if !(area.is_all_cols() && area.contains(row, 0)) => {
            v.choose((row, 0), (row, MAX_COLS - 1));
        }
        Hit::Column(col) if !(area.is_all_rows() && area.contains(0, col)) => {
            v.choose((0, col), (MAX_ROWS - 1, col));
        }
        Hit::Cell(row, col) if !area.contains(row, col) => v.choose((row, col), (row, col)),
        _ => {}
    }
    let menu = Menu::Cells {
        x: p.window_x,
        y: p.window_y,
    };
    if !v.asks_before_menu(&menu) {
        v.menu = Some(menu);
    }
    focus_input(tx);
}

impl SheetView {
    pub(super) fn choose_all(&mut self) {
        self.choose((0, 0), (MAX_ROWS - 1, MAX_COLS - 1));
    }

    /// Chooses the cells from the first one to another.
    pub(super) fn extend(&mut self, head: select::Cell) {
        if self.head != head {
            self.choose(self.anchor, head);
        }
    }

    pub(super) fn start_editing(&mut self) {
        if self.can_edit {
            self.mode = Mode::Edit;
            let end = self.input.text.len();
            self.input.set_selection(end, end);
            self.revision += 1;
        }
    }

    /// Where an area lies in a pane: left, top, width, and height.
    fn rect(&self, g: &Geometry, pane: &Pane, area: Area) -> Option<[f32; 4]> {
        let metrics = self.canvas.metrics();
        // Far edges come close enough for the numbers to stay exact.
        let along = |from: f64, to: f64, start: f64, room: f32| {
            let low = (from * g.unit - start).max(-20.0);
            let high = (to * g.unit - start).min(f64::from(room) + 20.0);
            (high > low && high > 0.0 && low < f64::from(room))
                .then_some((low as f32, (high - low) as f32))
        };
        let (x, w) = along(
            metrics.x(area.left),
            metrics.x(area.right + 1),
            pane.from.0,
            pane.w,
        )?;
        let (y, h) = along(
            metrics.y(area.top),
            metrics.y(area.bottom + 1),
            pane.from.1,
            pane.h,
        )?;
        Some([x, y, w, h])
    }

    /// The bottom right corner of an area in the grid, when it is in view.
    fn corner(&self, area: Area) -> Option<(f32, f32)> {
        let g = self.geometry();
        let metrics = self.canvas.metrics();
        g.panes().into_iter().find_map(|pane| {
            let x = (metrics.x(area.right + 1) * g.unit - pane.from.0) as f32;
            let y = (metrics.y(area.bottom + 1) * g.unit - pane.from.1) as f32;
            let is_inside = x > 0.0 && x <= pane.w + 1.0 && y > 0.0 && y <= pane.h + 1.0;
            is_inside.then_some((pane.x + x, pane.y + y))
        })
    }

    /// The pieces of the drawn sheet that a part of a pane shows, placed from the corner of the part.
    fn pieces_in(&self, pane: &Pane, screen_scale: f64, part: [f32; 4]) -> Vec<El> {
        // Whole pixels keep the text sharp.
        let snap = |v: f64| (v * screen_scale).round() / screen_scale;
        let (w, h) = (
            (f64::from(PIECE.0) / screen_scale) as f32,
            (f64::from(PIECE.1) / screen_scale) as f32,
        );
        let mut pieces: Vec<_> = self.tiles.pieces.iter().collect();
        pieces.sort_unstable_by_key(|p| p.0);
        let mut shown = Vec::new();
        for ((x, y), piece) in pieces {
            let left = (*x as f64 * f64::from(PIECE.0) / screen_scale - snap(pane.from.0)) as f32;
            let top = (*y as f64 * f64::from(PIECE.1) / screen_scale - snap(pane.from.1)) as f32;
            if overlap([left, top, w, h], part) {
                shown.push(
                    el().key(format!("piece-{x}-{y}"))
                        .absolute(left - part[0], top - part[1])
                        .size(w, h)
                        .pixels(&piece.pixels),
                );
            }
        }
        shown
    }

    /// `above` lies over the cells and what is chosen, but under a value that is being typed.
    fn pane(&self, g: &Geometry, pane: &Pane, above: Vec<El>, t: &ThemeTokens) -> El {
        let screen_scale = self.tiles.scale / g.unit;
        let mut view = el()
            .absolute(pane.x, pane.y)
            .size(pane.w, pane.h)
            .clip_rounded(0.0)
            .fill(rgb([255; 3]));
        view = view.children(self.pieces_in(pane, screen_scale, [0.0, 0.0, pane.w, pane.h]));
        let place = |[x, y, w, h]: [f32; 4]| el().absolute(x, y).size(w, h).inert();
        if let Some(copied) = &self.copied
            && copied.sheet == self.sheet().name
            && let Some(rect) = self.rect(g, pane, copied.area)
        {
            view = view.child(place(rect).border(1.5, t.accent).border_dash(4.0, 3.0));
        }
        let own = self.area();
        let (row, col) = self.cursor;
        let cursor = self.sheet().merge_at(row, col);
        let cursor = cursor.unwrap_or(Area::cell(row, col));
        if own != cursor
            && let Some([x, y, w, h]) = self.rect(g, pane, own)
        {
            // The cell in use stays clear, because typing goes there.
            let tint = t.accent.alpha(0.12);
            if let Some([ax, ay, aw, ah]) = self.rect(g, pane, cursor) {
                let parts = [
                    [x, y, w, ay - y],
                    [x, ay + ah, w, y + h - ay - ah],
                    [x, ay, ax - x, ah],
                    [ax + aw, ay, x + w - ax - aw, ah],
                ];
                for part in parts.into_iter().filter(|p| p[2] > 0.0 && p[3] > 0.0) {
                    view = view.child(place(part).fill(tint));
                }
            } else {
                view = view.child(place([x, y, w, h]).fill(tint));
            }
            view = view.child(place([x, y, w, h]).outline(1.0, -1.0, t.accent));
        }
        if let Some(rect) = self.rect(g, pane, cursor) {
            view = view.child(
                place(rect)
                    .key("sheet-active-cell")
                    .outline(2.0, -1.0, t.accent),
            );
        }
        // Drawings cover what marks the cells under them, so their part is shown again.
        if let Some(chosen) = self.rect(g, pane, own) {
            let drawings = (0..self.sheet().drawings.len())
                .filter_map(|index| self.frame_in(g, pane, self.frame(index)?))
                .filter(|frame| overlap(*frame, chosen));
            for frame in drawings {
                let part = self.pieces_in(pane, screen_scale, frame);
                view = view.child(place(frame).clip_rounded(0.0).children(part));
            }
        }
        view = view.children(above);
        if let Some((_, from, to)) = &self.pointed
            && let Some(rect) = self.rect(g, pane, select::area(self.sheet(), *from, *to))
        {
            view = view.child(
                place(rect)
                    .fill(t.success.alpha(0.12))
                    .border(1.5, t.success)
                    .border_dash(4.0, 3.0),
            );
        }
        if let Some(Drag::Fill { to, .. }) = self.drag
            && let Some(rect) = self.rect(g, pane, to)
        {
            view = view.child(place(rect).border(1.5, t.accent).border_dash(3.0, 2.0));
        }
        if self.mode != Mode::Ready
            && let Some(rect) = self.rect(g, pane, cursor)
        {
            view = view.child(self.typed(rect, g, t));
        }
        view
    }

    /// The value that is being typed, in its cell.
    fn typed(&self, [x, y, w, h]: [f32; 4], g: &Geometry, t: &ThemeTokens) -> El {
        let style = self.style();
        let unit = g.unit as f32;
        let mut font = t.body;
        font.size = style.font.size * unit;
        font.line_height = 0.0;
        font.weight = if style.font.bold { 700.0 } else { 400.0 };
        font.italic = style.font.italic;
        let ink = rgb([0; 3]);
        let at = self.input.focus.min(self.input.text.len());
        let (before, after) = self.input.text.split_at(at);
        let part = |part: &str| text(part.to_owned()).font(font).color(ink).nowrap();
        row()
            .key("sheet-typed")
            .absolute(x, y)
            .min_w(w)
            .h(h.max(font.size * 1.3))
            .px(2.0 * unit)
            .center_y()
            .fill(rgb([255; 3]))
            .outline(2.0, -1.0, t.accent)
            .inert()
            .a11y_hidden()
            .child(part(before))
            .child(el().w(1.0).h(font.size * 1.15).fill(ink))
            .child(part(after))
    }

    fn headings(&self, g: &Geometry, is_across: bool, t: &ThemeTokens) -> Vec<El> {
        let metrics = self.canvas.metrics();
        let own = self.area();
        let mut parts = Vec::new();
        for pane in g.panes() {
            // Each heading belongs to the panes along one edge.
            let is_first = if is_across {
                pane.y == g.top
            } else {
                pane.x == g.left
            };
            if !is_first {
                continue;
            }
            let (start, room) = if is_across {
                (pane.from.0, pane.w)
            } else {
                (pane.from.1, pane.h)
            };
            let (from, to) = (start / g.unit, (start + f64::from(room)) / g.unit);
            let (first, last) = if is_across {
                (metrics.col_at(from), metrics.col_at(to).min(MAX_COLS - 1))
            } else {
                (metrics.row_at(from), metrics.row_at(to).min(MAX_ROWS - 1))
            };
            let mut strip = if is_across {
                el().absolute(pane.x, 0.0).size(pane.w, g.top)
            } else {
                el().absolute(0.0, pane.y).size(g.left, pane.h)
            }
            .clip_rounded(0.0);
            for index in first..=last {
                let (low, high) = if is_across {
                    (metrics.x(index), metrics.x(index + 1))
                } else {
                    (metrics.y(index), metrics.y(index + 1))
                };
                if high <= low {
                    continue;
                }
                let at = (low * g.unit - start) as f32;
                let size = ((high - low) * g.unit) as f32;
                let (is_chosen, is_whole) = if is_across {
                    let is_in = (own.left..=own.right).contains(&index);
                    (is_in, is_in && own.is_all_rows())
                } else {
                    let is_in = (own.top..=own.bottom).contains(&index);
                    (is_in, is_in && own.is_all_cols())
                };
                let label = if is_across {
                    col_name(index)
                } else {
                    (index + 1).to_string()
                };
                let (fill, ink) = match (is_whole, is_chosen) {
                    (true, _) => (t.accent, t.accent_on),
                    (_, true) => (t.accent_soft, t.text_base),
                    _ => (t.sidebar_bg, t.text_muted),
                };
                let key = format!("heading-{index}");
                let cell = if is_across {
                    row()
                        .key(key)
                        .absolute(at, 0.0)
                        .size(size, g.top)
                        .border_sides([0.0, 1.0, 1.0, 0.0], t.border_muted)
                } else {
                    row()
                        .key(key)
                        .absolute(0.0, at)
                        .size(g.left, size)
                        .border_sides([0.0, 1.0, 1.0, 0.0], t.border_muted)
                };
                let is_shown = size > if is_across { 10.0 } else { 9.0 };
                strip = strip.child(cell.center().clip_rounded(0.0).fill(fill).children(
                    is_shown.then(|| {
                        text(label)
                            .font(t.caption)
                            .color(ink)
                            .align(Align::Center)
                            .nowrap()
                    }),
                ));
            }
            if self.can_edit && !self.is_text_file() {
                for index in first..=last {
                    let (low, edge) = if is_across {
                        (metrics.x(index), metrics.x(index + 1))
                    } else {
                        (metrics.y(index), metrics.y(index + 1))
                    };
                    // A hidden one would lie over the edge of the one before it.
                    if edge <= low {
                        continue;
                    }
                    let at = (edge * g.unit - start) as f32 - 3.0;
                    let edge = if is_across {
                        el().absolute(at, 0.0)
                            .size(6.0, g.top)
                            .cursor(Cursor::ResizeColumn)
                    } else {
                        el().absolute(0.0, at)
                            .size(g.left, 6.0)
                            .cursor(Cursor::ResizeRow)
                    };
                    let edge = edge.key(format!("edge-{index}"));
                    strip = strip.child(edge.on_drag(move |s: &mut AppState, d, tx| {
                        drag_edge(s, is_across, index, d, tx);
                    }));
                }
            }
            parts.push(strip);
        }
        parts
    }

    fn scroll_bar(&self, g: &Geometry, is_vertical: bool, t: &ThemeTokens) -> Option<El> {
        let (room, whole, scroll, end) = if is_vertical {
            (g.size.1 - g.top - BAR, g.whole.1, g.scroll.1, g.end().1)
        } else {
            (g.size.0 - g.left - BAR, g.whole.0, g.scroll.0, g.end().0)
        };
        if end <= 0.0 || room < 40.0 {
            return None;
        }
        let length = (room * (f64::from(room) / whole) as f32).clamp(24.0, room);
        let free = room - length;
        let at = free * (scroll / end) as f32;
        let thumb = if is_vertical {
            el().absolute(g.size.0 - BAR, g.top + at)
                .size(BAR, length)
                .key("sheet-scroll-down")
        } else {
            el().absolute(g.left + at, g.size.1 - BAR)
                .size(length, BAR)
                .key("sheet-scroll-across")
        };
        let inner = if is_vertical {
            el().absolute(2.0, 2.0).size(BAR - 4.0, length - 4.0)
        } else {
            el().absolute(2.0, 2.0).size(length - 4.0, BAR - 4.0)
        };
        let ink = t.scrim.alpha(0.35);
        let thumb = thumb.child(inner.radius(3.0).fill(ink));
        Some(thumb.on_drag(move |s: &mut AppState, d, tx| {
            let Some(v) = view_mut(s) else { return };
            let axis = usize::from(is_vertical);
            match (d.phase, v.drag) {
                (Phase::Down, _) => {
                    v.drag = Some(Drag::Bar {
                        is_vertical,
                        from: scroll,
                    });
                }
                (Phase::Move, Some(Drag::Bar { from, .. })) if free > 0.0 => {
                    let by = f64::from(if is_vertical { d.dy } else { d.dx });
                    v.scroll[axis] = (from + by / f64::from(free) * end).clamp(0.0, end);
                    tx.wake_after(Duration::ZERO);
                }
                (Phase::Up, _) => {
                    v.drag = None;
                    focus_input(tx);
                }
                _ => {}
            }
            tx.settle();
        }))
    }
}

pub(super) fn grid(v: &SheetView, k: &Kit, t: &ThemeTokens) -> El {
    let g = v.geometry();
    let mut root = el()
        .key("spreadsheet-grid")
        .role("grid")
        .label(format!("Cells of {}", v.sheet().name))
        .a11y_value(format!("{}: {}", v.address(), v.content(v.cursor)))
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .clip_rounded(0.0)
        .fill(t.sidebar_bg)
        .on_layout_tx(|s: &mut AppState, [x, y, w, h], tx| {
            if let Some(v) = view_mut(s) {
                v.live.forms.room = [x, y, w, h];
                let was_seen = v.corner(Area::cell(v.cursor.0, v.cursor.1)).is_some();
                v.size = [w, h];
                if was_seen && v.shows_panel() {
                    // The panel takes room from the cells, but not the view of the chosen one.
                    v.reveal(v.cursor);
                }
                tx.wake_after(Duration::ZERO);
            }
        })
        .on_wheel(wheel)
        .on_magnify(|s: &mut AppState, e, tx| {
            if let Some(v) = view_mut(s) {
                v.set_zoom(v.zoom * f64::from(1.0 + e.delta));
                tx.settle();
                tx.wake_after(Duration::ZERO);
            }
            true
        })
        .on_drag(drag)
        .on_secondary_press_local(right_click);
    for (number, pane) in g.panes().iter().enumerate() {
        let mut above = v.drawings_in(&g, pane, number, t);
        above.extend(v.macro_buttons_in(&g, pane, number, t));
        root = root.child(v.pane(&g, pane, above, t));
    }
    root = root
        .children(v.headings(&g, true, t))
        .children(v.headings(&g, false, t))
        .child(
            col()
                .key("sheet-corner")
                .label("Choose all cells")
                .absolute(0.0, 0.0)
                .size(g.left, g.top)
                .fill(t.sidebar_bg)
                .border_sides([0.0, 1.0, 1.0, 0.0], t.border_muted),
        );
    // Lines that show where the frozen cells end.
    if g.frozen.0 > 0.0 {
        let x = g.left + g.frozen.0 as f32;
        root = root.child(
            el().absolute(x - 0.5, 0.0)
                .size(1.0, g.size.1)
                .fill(t.border_strong)
                .inert(),
        );
    }
    if g.frozen.1 > 0.0 {
        let y = g.top + g.frozen.1 as f32;
        root = root.child(
            el().absolute(0.0, y - 0.5)
                .size(g.size.0, 1.0)
                .fill(t.border_strong)
                .inert(),
        );
    }
    let area = v.area();
    if v.can_edit
        && v.is_ready()
        && v.picked.is_none()
        && !area.is_all_rows()
        && !area.is_all_cols()
        && let Some((x, y)) = v.corner(area)
    {
        root = root.child(
            el().key("sheet-fill-handle")
                .label("Drag to fill")
                .absolute(x - HANDLE / 2.0 - 1.0, y - HANDLE / 2.0 - 1.0)
                .size(HANDLE, HANDLE)
                .fill(t.accent)
                .outline(1.0, 0.0, rgb([255; 3]))
                .cursor(Cursor::ResizeNwse)
                .on_drag(drag_handle),
        );
    }
    let metrics = v.canvas.metrics();
    match v.drag {
        Some(Drag::Width { col, points }) => {
            let start = metrics.x(col) * g.unit;
            let scrolled = if start < g.frozen.0 { 0.0 } else { g.scroll.0 };
            let x = g.left + (start - scrolled) as f32 + points * g.unit as f32;
            root = root.child(
                el().absolute(x, 0.0)
                    .size(1.0, g.size.1)
                    .fill(t.accent)
                    .inert(),
            );
        }
        Some(Drag::Height { row, points }) => {
            let start = metrics.y(row) * g.unit;
            let scrolled = if start < g.frozen.1 { 0.0 } else { g.scroll.1 };
            let y = g.top + (start - scrolled) as f32 + points * g.unit as f32;
            root = root.child(
                el().absolute(0.0, y)
                    .size(g.size.0, 1.0)
                    .fill(t.accent)
                    .inert(),
            );
        }
        _ => {}
    }
    root.children(v.scroll_bar(&g, true, t))
        .children(v.scroll_bar(&g, false, t))
        .children(v.drawing_card(&g, k, t))
}

/// How far from the left of the grid a cell ends.
#[cfg(test)]
pub(super) fn cell_edge(s: &AppState, name: &str) -> f32 {
    let v = super::view(s).expect("an open sheet");
    let area = Area::parse(name).expect("a cell name");
    v.corner(area).expect("the cell is in view").0
}

#[cfg(test)]
pub(super) fn cell_center(s: &AppState, name: &str) -> (f32, f32) {
    let v = super::view(s).expect("an open sheet");
    let g = v.geometry();
    let area = Area::parse(name).expect("a cell name");
    g.panes()
        .iter()
        .find_map(|p| {
            v.rect(&g, p, area)
                .map(|[x, y, w, h]| (p.x + x + w / 2.0, p.y + y + h / 2.0))
        })
        .expect("the cell is in view")
}
