//! The slide at full size: selecting, moving, resizing, and turning shapes.

use std::f32::consts::{FRAC_PI_2, PI};

use cowork_office::render::{Rect, text::Align as TextAlign};
use cowork_office::slides::{Anchor, ShapeBox};
use rune::{
    Align, Color, Cursor, Drag, El, Family, Mark, Phase, SurfaceFit, TextStyle, Tx, col, el,
    text_input,
};
use rune_kit::Kit;
use serde_json::{Value, json};

use super::view::Menu;
use super::{DeckEditor, Typing, clipboard, effects, keys, media, with};
use crate::state::AppState;
use crate::theme::ThemeTokens;
use crate::views::preview::presentation::slide_color;

/// Sizes on screen, in window points.
const HANDLE: f32 = 9.0;
const TURN_REACH: f32 = 22.0;
const SNAP: f32 = 5.0;
const MIN_SIDE: f32 = 6.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Grip {
    Move,
    /// The dragged edges: -1 for left or top, 1 for right or bottom, 0 for neither.
    Size(i8, i8),
    Turn,
    /// Draws a frame around the shapes to select.
    Choose,
}

#[derive(Clone)]
struct Frame {
    id: String,
    rect: Rect,
    /// Degrees clockwise.
    rotation: f32,
    kind: &'static str,
}

impl Frame {
    fn of(shape: &ShapeBox) -> Self {
        Self {
            id: shape.id.clone(),
            rect: shape.rect,
            rotation: shape.rotation,
            kind: shape.kind,
        }
    }

    /// Where a slide point is, from the center of the upright shape.
    fn local(&self, at: [f32; 2]) -> [f32; 2] {
        let [cx, cy] = center(self.rect);
        turn([at[0] - cx, at[1] - cy], -self.rotation)
    }
}

pub(super) struct Gesture {
    grip: Grip,
    from: [f32; 2],
    at: [f32; 2],
    keeps_shape: bool,
    before: Vec<Frame>,
    now: Vec<Frame>,
    /// Lines that edges and centers stick to, across and down.
    targets: [Vec<f32>; 2],
    guides: [Option<f32>; 2],
    is_moved: bool,
    /// What a press without a drag selects.
    on_click: Option<String>,
}

fn center(r: Rect) -> [f32; 2] {
    [r.x + r.w / 2.0, r.y + r.h / 2.0]
}

fn turn([x, y]: [f32; 2], degrees: f32) -> [f32; 2] {
    let (s, c) = degrees.to_radians().sin_cos();
    [x * c - y * s, x * s + y * c]
}

fn union(rects: impl IntoIterator<Item = Rect>) -> Option<Rect> {
    rects.into_iter().reduce(|a, b| {
        let (x, y) = (a.x.min(b.x), a.y.min(b.y));
        let right = (a.x + a.w).max(b.x + b.w);
        let bottom = (a.y + a.h).max(b.y + b.h);
        Rect::new(x, y, right - x, bottom - y)
    })
}

/// The distance to the nearest target from any of `edges`, and that target.
fn snap(edges: [f32; 3], targets: &[f32], reach: f32) -> Option<(f32, f32)> {
    let all = edges
        .iter()
        .flat_map(|e| targets.iter().map(move |t| (t - e, *t)));
    all.filter(|(d, _)| d.abs() <= reach)
        .min_by(|a, b| a.0.abs().total_cmp(&b.0.abs()))
}

fn rounded(v: f32) -> Value {
    ((f64::from(v) * 100.0).round() / 100.0).into()
}

/// The part of a selected shape's frame under the pointer.
fn grip_at(frame: &Frame, at: [f32; 2], zoom: f32) -> Option<Grip> {
    let [x, y] = frame.local(at);
    let (w, h) = (frame.rect.w / 2.0, frame.rect.h / 2.0);
    let near = (HANDLE / 2.0 + 3.0) / zoom;
    if x.abs() <= near && (y + h + TURN_REACH / zoom).abs() <= near {
        return Some(Grip::Turn);
    }
    let side = |v: f32, half: f32| {
        if (v - half).abs() <= near {
            Some(1)
        } else if (v + half).abs() <= near {
            Some(-1)
        } else if v.abs() <= near {
            Some(0)
        } else {
            None
        }
    };
    let (h_side, v_side) = (side(x, w)?, side(y, h)?);
    // Small shapes keep some room for moving them.
    let has = |half: f32, side: i8| side != 0 || half * zoom > HANDLE * 1.5;
    ((h_side, v_side) != (0, 0) && has(w, h_side) && has(h, v_side))
        .then_some(Grip::Size(h_side, v_side))
}

fn resized(before: &Frame, (h, v): (i8, i8), by: [f32; 2], keeps_shape: bool) -> Rect {
    let [dx, dy] = turn(by, -before.rotation);
    let old = before.rect;
    let least = if before.kind == "line" { 0.0 } else { MIN_SIDE };
    let grown = |size: f32, side: i8, by: f32| (size + f32::from(side) * by).max(least);
    let mut width = grown(old.w, h, dx);
    let mut height = grown(old.h, v, dy);
    if keeps_shape && h != 0 && v != 0 && old.w > 0.0 && old.h > 0.0 {
        let scale = (width / old.w).max(height / old.h);
        (width, height) = (old.w * scale, old.h * scale);
    }
    // The opposite corner stays where it is, also when the shape is turned.
    let shift = turn(
        [
            f32::from(h) * (width - old.w) / 2.0,
            f32::from(v) * (height - old.h) / 2.0,
        ],
        before.rotation,
    );
    let [cx, cy] = center(old);
    Rect::new(
        cx + shift[0] - width / 2.0,
        cy + shift[1] - height / 2.0,
        width,
        height,
    )
}

impl Gesture {
    fn new(grip: Grip, from: [f32; 2], before: Vec<Frame>) -> Self {
        Self {
            grip,
            from,
            at: from,
            keeps_shape: false,
            now: before.clone(),
            before,
            targets: [Vec::new(), Vec::new()],
            guides: [None, None],
            is_moved: false,
            on_click: None,
        }
    }

    /// The operations that make this drag real.
    pub fn moves(&self, slide: &str) -> Vec<Value> {
        if !self.is_moved || self.grip == Grip::Choose {
            return Vec::new();
        }
        self.now
            .iter()
            .map(|f| {
                let mut op = json!({ "op": "set_position", "slide": slide, "shape": f.id });
                if self.grip == Grip::Turn {
                    op["rotation"] = rounded(f.rotation);
                    return op;
                }
                op["x"] = rounded(f.rect.x);
                op["y"] = rounded(f.rect.y);
                if self.grip != Grip::Move {
                    op["width"] = rounded(f.rect.w);
                    op["height"] = rounded(f.rect.h);
                }
                op
            })
            .collect()
    }

    fn drag(&mut self, at: [f32; 2], zoom: f32) {
        self.at = at;
        let by = [at[0] - self.from[0], at[1] - self.from[1]];
        self.is_moved |= by[0].abs().max(by[1].abs()) * zoom > 3.0;
        if !self.is_moved {
            return;
        }
        self.guides = [None, None];
        self.now.clone_from(&self.before);
        match self.grip {
            Grip::Choose => {}
            Grip::Move => {
                let mut by = by;
                if let Some(all) = union(self.before.iter().map(bounds)) {
                    let edges = [[all.x, all.w], [all.y, all.h]];
                    for (axis, [start, size]) in edges.into_iter().enumerate() {
                        let start = start + by[axis];
                        let edges = [start, start + size / 2.0, start + size];
                        if let Some((d, line)) = snap(edges, &self.targets[axis], SNAP / zoom) {
                            by[axis] += d;
                            self.guides[axis] = Some(line);
                        }
                    }
                }
                for frame in &mut self.now {
                    frame.rect.x += by[0];
                    frame.rect.y += by[1];
                }
            }
            Grip::Size(h, v) => {
                let Some(before) = self.before.first() else {
                    return;
                };
                let mut by = by;
                if before.rotation == 0.0 {
                    let r = before.rect;
                    for (axis, (side, start, size)) in
                        [(h, r.x, r.w), (v, r.y, r.h)].into_iter().enumerate()
                    {
                        let edge = if side < 0 { start } else { start + size } + by[axis];
                        if side != 0
                            && !self.keeps_shape
                            && let Some((d, line)) =
                                snap([edge; 3], &self.targets[axis], SNAP / zoom)
                        {
                            by[axis] += d;
                            self.guides[axis] = Some(line);
                        }
                    }
                }
                self.now[0].rect = resized(before, (h, v), by, self.keeps_shape);
            }
            Grip::Turn => {
                let Some(before) = self.before.first() else {
                    return;
                };
                let [cx, cy] = center(before.rect);
                let angle = (at[1] - cy).atan2(at[0] - cx) + FRAC_PI_2;
                let mut degrees = (angle * 180.0 / PI).rem_euclid(360.0);
                let (step, reach) = if self.keeps_shape {
                    (15.0, 7.5)
                } else {
                    (45.0, 3.0)
                };
                let nearest = (degrees / step).round() * step;
                if (degrees - nearest).abs() <= reach {
                    degrees = nearest.rem_euclid(360.0);
                }
                self.now[0].rotation = degrees;
            }
        }
    }

    fn chosen_area(&self) -> Rect {
        let ([ax, ay], [bx, by]) = (self.from, self.at);
        Rect::new(ax.min(bx), ay.min(by), (ax - bx).abs(), (ay - by).abs())
    }
}

/// The upright rectangle around a turned frame.
fn bounds(frame: &Frame) -> Rect {
    let r = frame.rect;
    let (s, c) = frame.rotation.to_radians().sin_cos();
    let (w, h) = (r.w * c.abs() + r.h * s.abs(), r.w * s.abs() + r.h * c.abs());
    let [cx, cy] = center(r);
    Rect::new(cx - w / 2.0, cy - h / 2.0, w, h)
}

fn is_on(shape: &ShapeBox, at: [f32; 2], slack: f32) -> bool {
    if !shape.contains(at[0], at[1], slack) {
        return false;
    }
    if shape.kind != "line" || shape.rect.w.min(shape.rect.h) <= slack * 2.0 {
        return shape.kind != "group";
    }
    // Only one diagonal is drawn, but both are easy to hit.
    let [x, y] = Frame::of(shape).local(at);
    let (w, h) = (shape.rect.w / 2.0, shape.rect.h / 2.0);
    ((x * h).abs() - (y * w).abs()).abs() / w.hypot(h) <= slack
}

impl DeckEditor {
    fn frames(&self) -> Vec<Frame> {
        let selected = self.selected.iter();
        selected
            .filter_map(|id| self.shape(id).map(Frame::of))
            .collect()
    }

    fn shape_at(&self, at: [f32; 2], zoom: f32) -> Option<&ShapeBox> {
        self.shapes().iter().rev().find(|s| {
            let slack = if s.kind == "line" { 5.0 } else { 1.0 };
            is_on(s, at, slack / zoom)
        })
    }

    fn grip_under(&self, at: [f32; 2], zoom: f32) -> Option<Grip> {
        match self.frames().as_slice() {
            [frame] if self.typing.is_none() => grip_at(frame, at, zoom),
            _ => None,
        }
    }

    /// The shape and the groups around it, from the inside out.
    fn around(&self, shape: &ShapeBox) -> Vec<String> {
        let mut out = vec![shape.id.clone()];
        let mut parent = shape.parent.clone();
        while let Some(id) = parent.filter(|id| !out.contains(id)) {
            parent = self.shape(&id).and_then(|s| s.parent.clone());
            out.push(id);
        }
        out
    }

    fn cell_at(shape: &ShapeBox, at: [f32; 2]) -> Option<(usize, usize)> {
        let (columns, rows) = shape.grid.as_ref()?;
        let find = |sizes: &[f32], share: f32| {
            let goal = share * sizes.iter().sum::<f32>();
            let mut end = 0.0;
            let found = sizes.iter().position(|size| {
                end += size;
                goal < end
            });
            found.or(sizes.len().checked_sub(1))
        };
        let r = shape.rect;
        Some(shape.cell_over(
            find(rows, (at[1] - r.y) / r.h.max(1.0))?,
            find(columns, (at[0] - r.x) / r.w.max(1.0))?,
        ))
    }

    pub(super) fn press(&mut self, at: [f32; 2], shift: bool, clicks: u32, zoom: f32) {
        if !self.finish_editing() {
            return;
        }
        self.error = None;
        if let Some(grip) = self.grip_under(at, zoom).filter(|_| clicks < 2) {
            let frames = self.frames();
            // Pictures keep their shape unless shift is held, everything else the other way round.
            let is_picture = frames.first().is_some_and(|f| f.kind == "picture");
            let mut gesture = Gesture::new(grip, at, frames);
            gesture.keeps_shape = if grip == Grip::Turn {
                shift
            } else {
                is_picture != shift
            };
            gesture.targets = self.targets();
            self.gesture = Some(gesture);
            return;
        }
        let Some(shape) = self.shape_at(at, zoom) else {
            if !shift {
                self.selected.clear();
            }
            self.gesture = Some(Gesture::new(Grip::Choose, at, Vec::new()));
            return;
        };
        if clicks >= 2 {
            let (id, cell) = (shape.id.clone(), Self::cell_at(shape, at));
            if self.begin_typing(&id, cell, false) || self.error.is_some() {
                return;
            }
        }
        let Some(shape) = self.shape_at(at, zoom) else {
            return;
        };
        let path = self.around(shape);
        let level = path.iter().position(|id| self.selected.contains(id));
        let mut on_click = None;
        match (shift, level) {
            (true, Some(level)) => {
                self.selected.retain(|id| *id != path[level]);
                return;
            }
            (true, None) => self.selected.extend(path.last().cloned()),
            // A second press on a group reaches the shape inside it.
            (false, Some(level)) if level > 0 => on_click = Some(path[level - 1].clone()),
            (false, Some(level)) => on_click = Some(path[level].clone()),
            (false, None) => self.selected = path.last().cloned().into_iter().collect(),
        }
        let mut gesture = Gesture::new(Grip::Move, at, self.frames());
        gesture.on_click = on_click;
        gesture.targets = self.targets();
        self.gesture = Some(gesture);
    }

    /// Selects the shape under a right click, unless it is selected already. Returns false when
    /// typed text has to stay open.
    fn point_out(&mut self, at: [f32; 2], zoom: f32) -> bool {
        if !self.finish_editing() {
            return false;
        }
        let path = self.shape_at(at, zoom).map(|shape| self.around(shape));
        let path = path.unwrap_or_default();
        if !path.iter().any(|id| self.selected.contains(id)) {
            self.selected = path.last().cloned().into_iter().collect();
        }
        true
    }

    /// Edges and centers of the slide and of the shapes that stay where they are.
    fn targets(&self) -> [Vec<f32>; 2] {
        let (width, height) = self.now.deck.size();
        let mut out = [
            vec![0.0, width / 2.0, width],
            vec![0.0, height / 2.0, height],
        ];
        for shape in self.shapes().iter().filter(|s| s.parent.is_none()) {
            if !self.selected.contains(&shape.id) {
                let r = shape.bounds();
                out[0].extend([r.x, r.x + r.w / 2.0, r.x + r.w]);
                out[1].extend([r.y, r.y + r.h / 2.0, r.y + r.h]);
            }
        }
        out
    }

    pub(super) fn drag_to(&mut self, at: [f32; 2], zoom: f32) {
        if let Some(gesture) = &mut self.gesture {
            gesture.drag(at, zoom);
        }
    }

    pub(super) fn release(&mut self) {
        let Some(gesture) = self.gesture.take() else {
            return;
        };
        if gesture.grip == Grip::Choose {
            if gesture.is_moved {
                let area = gesture.chosen_area();
                let inside: Vec<String> = self
                    .shapes()
                    .iter()
                    .filter(|s| s.parent.is_none() && !self.selected.contains(&s.id))
                    .filter(|s| {
                        let r = s.bounds();
                        r.x >= area.x
                            && r.y >= area.y
                            && r.x + r.w <= area.x + area.w
                            && r.y + r.h <= area.y + area.h
                    })
                    .map(|s| s.id.clone())
                    .collect();
                self.selected.extend(inside);
            }
            return;
        }
        if !gesture.is_moved {
            if let Some(id) = gesture.on_click {
                self.selected = vec![id];
            }
            return;
        }
        let moves = gesture.moves(&self.slide);
        if self.edit(super::Reach::Slide, moves).is_none() {
            return;
        }
        // The frame stays put until the new picture arrives.
        if let Some(main) = &mut self.main {
            for frame in gesture.now {
                if let Some(shape) = main.shapes.iter_mut().find(|s| s.id == frame.id) {
                    shape.rect = frame.rect;
                    shape.rotation = frame.rotation;
                }
            }
        }
    }

    fn cursor_at(&self, at: [f32; 2], zoom: f32) -> Cursor {
        match self.grip_under(at, zoom) {
            Some(Grip::Turn) => Cursor::Grab,
            Some(Grip::Size(h, v)) => {
                let rotation = self.frames().first().map_or(0.0, |f| f.rotation);
                let angle = f32::from(v).atan2(f32::from(h)).to_degrees() + rotation;
                match (angle.rem_euclid(180.0) / 45.0).round() as i32 % 4 {
                    0 => Cursor::ResizeEw,
                    1 => Cursor::ResizeNwse,
                    2 => Cursor::ResizeNs,
                    _ => Cursor::AllScroll,
                }
            }
            _ if self.shape_at(at, zoom).is_some() => Cursor::Move,
            _ => Cursor::Default,
        }
    }
}

fn on_drag(s: &mut AppState, d: &mut Drag, tx: &mut Tx) {
    let point = |e: &DeckEditor| {
        let zoom = (d.w / e.now.deck.size().0).max(0.01);
        ([d.x / zoom, d.y / zoom], zoom)
    };
    let is_typing = with(s, |e| {
        let (at, zoom) = point(e);
        match d.phase {
            Phase::Down => e.press(at, d.press_mods.shift, d.clicks, zoom),
            Phase::Move => e.drag_to(at, zoom),
            Phase::Up if d.cancelled() => e.gesture = None,
            Phase::Up => {
                e.drag_to(at, zoom);
                e.release();
            }
        }
        e.typing.is_some()
    });
    if d.phase == Phase::Down {
        keys::focus(is_typing == Some(true), tx);
    }
}

/// An element over part of the slide. It grows and shrinks with the picture under it.
fn over(rect: Rect, (width, height): (f32, f32)) -> El {
    el().absolute_frac(rect.x / width, rect.y / height)
        .w_frac((rect.w / width).max(0.001))
        .h_frac((rect.h / height).max(0.001))
}

fn handle(x: f32, y: f32, lift: f32, is_round: bool, t: &ThemeTokens) -> El {
    el().absolute_frac(x, y).size(0.0, 0.0).child(
        el().absolute(-HANDLE / 2.0, -HANDLE / 2.0 - lift)
            .size(HANDLE, HANDLE)
            .radius(if is_round { HANDLE / 2.0 } else { 2.0 })
            .fill(Color::WHITE)
            .border(1.5, t.accent),
    )
}

fn outline(frame: &Frame, size: (f32, f32), has_handles: bool, t: &ThemeTokens) -> El {
    let mut out = over(frame.rect, size)
        .rotate(frame.rotation.to_radians())
        .border(1.5, t.accent);
    if has_handles {
        out = out.child(handle(0.5, 0.0, TURN_REACH, true, t));
        for (x, y) in [
            (0.0, 0.0),
            (0.5, 0.0),
            (1.0, 0.0),
            (1.0, 0.5),
            (1.0, 1.0),
            (0.5, 1.0),
            (0.0, 1.0),
            (0.0, 0.5),
        ] {
            out = out.child(handle(x, y, 0.0, false, t));
        }
    }
    out
}

fn typing_view(e: &DeckEditor, typing: &Typing, size: (f32, f32), t: &ThemeTokens) -> El {
    let words = &typing.words;
    let zoom = e.view_width / size.0;
    let look = words.look_at(0..0);
    let points = look.size * words.scale * zoom;
    // Bold runs carry their own mark. Typing into an empty bold title needs a bold base.
    let weight = if look.bold && words.runs.is_empty() {
        700.0
    } else {
        400.0
    };
    let mut style = TextStyle::new(points, weight);
    style.family = Family::try_intern(&look.font).unwrap_or(Family::Sans);
    style.line_height = points * words.line;
    style.italic = look.italic && words.runs.is_empty();
    let align = match words.paragraphs.first().map(|p| p.align) {
        Some(TextAlign::Center) => Align::Center,
        Some(TextAlign::Right) => Align::End,
        _ => Align::Start,
    };
    let field = text_input(&typing.edit, style)
        .key("slides-typing")
        .label("Text on the slide")
        .color(slide_color(look.color))
        .caret(t.accent, t.selection_bg)
        .w_full()
        .min_w(0.0)
        .align(align)
        .return_inserts_newline(true)
        .on_edit(|s: &mut AppState| {
            let office = s.preview_ui.office.as_deref_mut();
            let deck = office.and_then(|e| e.deck.as_deref_mut());
            match deck.and_then(|d| d.typing.as_mut()) {
                Some(t) => &mut t.edit,
                None => &mut s.preview_ui.retired_field,
            }
        })
        .on_input_change(|s: &mut AppState, _: &mut Tx| {
            with(s, DeckEditor::typed);
        })
        .on_input_paste(|_: &mut AppState, content, tx| clipboard::paste_in_text(content, tx))
        .on_input_key(keys::typing_key);
    let mut area = col()
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(field);
    area = match words.anchor {
        Anchor::Top => area.justify_start(),
        Anchor::Middle => area.justify_center(),
        Anchor::Bottom => area.justify_end(),
    };
    // Turning happens around the shape's center, which is not the center of its text.
    let shape = e.shape(&typing.of.shape).map(|s| (s.rect, s.rotation));
    let (rect, rotation) = shape.unwrap_or((words.area, 0.0));
    let inner = Rect::new(
        words.area.x - rect.x,
        words.area.y - rect.y,
        words.area.w,
        words.area.h,
    );
    over(rect, size).rotate(rotation.to_radians()).child(
        over(inner, (rect.w.max(1.0), rect.h.max(1.0)))
            .border(1.0, t.accent.alpha(0.5))
            .child(area),
    )
}

pub(super) fn canvas(e: &DeckEditor, k: &Kit, t: &ThemeTokens) -> El {
    let size = e.now.deck.size();
    let picture = e
        .main
        .as_ref()
        .filter(|p| p.want.slide == e.slide)
        .or_else(|| e.thumbs.get(&e.slide));
    let mut page = el()
        .key("slides-canvas")
        .aspect_fit(size.0 / size.1)
        .fill(Color::WHITE)
        .shadow(1.0, 8.0, t.scrim.alpha(0.25))
        .cursor(e.cursor)
        .focusable(true)
        .role("group")
        .label(format!("Slide {}", e.index() + 1))
        .on_drag(on_drag)
        .on_key(keys::canvas_key)
        .on_secondary_press_local(|s: &mut AppState, p, _| {
            // The menu key opens the menu below the slide, for what is selected already.
            let is_key = p.x <= 0.0 && p.y >= p.h;
            with(s, |e| {
                let zoom = (p.w / e.now.deck.size().0).max(0.01);
                if is_key || e.point_out([p.x / zoom, p.y / zoom], zoom) {
                    e.menu = Some(Menu::Shape(p.window_x, p.window_y));
                }
            });
        })
        .on_pointer_move_local(|s: &mut AppState, p, tx| {
            let changed = with(s, |e| {
                let zoom = (p.w / e.now.deck.size().0).max(0.01);
                let cursor = e.cursor_at([p.x / zoom, p.y / zoom], zoom);
                std::mem::replace(&mut e.cursor, cursor) != cursor
            });
            if changed != Some(true) {
                tx.live_only();
            }
        })
        .on_layout_tx(|s: &mut AppState, [_, _, width, _], tx| {
            let scale = tx.scale().clamp(1.0, 3.0);
            let changed = with(s, |e| {
                let is_new = (e.view_width - width).abs() > 0.5 || e.scale != scale;
                (e.view_width, e.scale) = (width, scale);
                is_new
            });
            if changed != Some(true) {
                tx.live_only();
            }
        });
    if let Some(picture) = picture {
        page = page.pixels_fit(&picture.pixels, SurfaceFit::Stretch);
    }

    let mut marks = el().absolute(0.0, 0.0).w_full().h_full().inert();
    let frames = match &e.gesture {
        Some(gesture) if gesture.is_moved => gesture.now.clone(),
        _ => e.frames(),
    };
    if e.typing.is_none() {
        for frame in &frames {
            marks = marks.child(outline(frame, size, frames.len() == 1, t));
        }
    }
    if let Some(gesture) = e.gesture.as_ref().filter(|g| g.is_moved) {
        if gesture.grip == Grip::Choose {
            marks = marks.child(
                over(gesture.chosen_area(), size)
                    .fill(t.accent.alpha(0.12))
                    .border(1.0, t.accent),
            );
        }
        let [across, down] = gesture.guides;
        let line = || el().fill(t.accent);
        marks = marks
            .children(across.map(|x| line().absolute_frac(x / size.0, 0.0).w(1.0).h_full()))
            .children(down.map(|y| line().absolute_frac(0.0, y / size.1).h(1.0).w_full()));
    }
    page = page.child(marks);
    let is_dragging = e.gesture.as_ref().is_some_and(|g| g.is_moved);
    if !is_dragging {
        page = page.children(media::layer(e, k, t));
    }
    if let Some(typing) = &e.typing {
        page = page.child(typing_view(e, typing, size, t));
    }
    page.children(effects::stage(e))
}

/// Whether the toolbar should show a mark as on.
pub(super) fn has_mark(e: &DeckEditor, mark: &Mark) -> bool {
    e.look().is_some_and(|(look, _)| match mark {
        Mark::Bold => look.bold,
        Mark::Italic => look.italic,
        Mark::Underline => look.underline,
        _ => look.strike,
    })
}
