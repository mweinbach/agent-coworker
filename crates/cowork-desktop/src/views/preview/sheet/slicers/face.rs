//! The buttons and tiles of a slicer on the grid. The pixels under them have the frame and caption.

use std::time::Duration;

use cowork_office::sheets::layout::slicer::{
    GAP, LABEL, Places, SMALL_TEXT, SUMMARY, SlicerColors, TEXT_SIZE, TILE, button_width,
    first_tile, slicer_colors, slicer_places,
};
use cowork_office::sheets::slicers::{Buttons, Face, Slicer, Timeline};
use rune::{
    Cursor, El, Key, KeyEvent, Mods, Phase, TextStyle, Tx, WheelEvent, el, icon, row, text,
};

use super::{Choice, How, choose, choose_days, clear, open, toggle_several};
use crate::state::AppState;
use crate::theme::ThemeTokens;
use crate::views::preview::sheet::{INPUT, SheetView, icons, keys, rgb, view_mut};

/// The width of the bar that shows how far the buttons are scrolled.
const BAR: f32 = 4.0;

/// How long the content of a box is and how much of it is in view, in points.
#[derive(Clone, Copy)]
struct Reach {
    content: f64,
    view: f64,
    /// Where it stands when nobody has scrolled it.
    start: f64,
}

impl Reach {
    fn end(self) -> f64 {
        (self.content - self.view).max(0.0)
    }
}

fn step(own: &Buttons) -> f64 {
    f64::from(own.row_height + GAP)
}

fn reach(slicer: &Slicer, places: &Places) -> Reach {
    match &slicer.face {
        Face::Buttons(own) => {
            let rows = own.items.len().div_ceil(own.columns.max(1) as usize);
            Reach {
                content: rows as f64 * step(own) - f64::from(GAP),
                view: f64::from(places.body.h),
                start: 0.0,
            }
        }
        Face::Timeline(own) => {
            let periods = own.periods();
            Reach {
                content: periods.len() as f64 * f64::from(TILE.0),
                view: f64::from(places.body.w),
                start: first_tile(own, &periods, places.body.w) as f64 * f64::from(TILE.0),
            }
        }
    }
}

pub(super) fn button_key(index: usize, at: usize, number: usize) -> String {
    format!("sheet-slicer-{index}-item-{at}-{number}")
}

pub(super) fn part_key(index: usize, part: &str, number: usize) -> String {
    format!("sheet-slicer-{index}-{part}-{number}")
}

/// One slicer in one pane while it is drawn.
struct Drawn<'a> {
    view: &'a SheetView,
    slicer: &'a Slicer,
    index: usize,
    /// The number of the pane.
    number: usize,
    /// Points on the screen for one of the sheet.
    unit: f32,
    places: Places,
    colors: SlicerColors,
    can_use: bool,
    t: &'a ThemeTokens,
}

impl SheetView {
    /// The parts of a drawing that can be clicked, when it is a slicer.
    pub(in crate::views::preview::sheet) fn slicer_parts(
        &self,
        index: usize,
        number: usize,
        unit: f64,
        t: &ThemeTokens,
    ) -> Vec<El> {
        let (Some(slicer), Some((_, _, w, h))) = (self.slicer(index), self.frame(index)) else {
            return Vec::new();
        };
        if slicer.cache_part.is_empty() {
            return Vec::new();
        }
        let drawn = Drawn {
            view: self,
            slicer,
            index,
            number,
            unit: unit as f32,
            places: slicer_places(slicer, w as f32, h as f32),
            colors: slicer_colors(slicer.style.as_deref(), &self.book.theme),
            can_use: self.can_slice(slicer),
            t,
        };
        let mut parts = drawn.head();
        match &slicer.face {
            Face::Buttons(own) => parts.push(drawn.buttons(own)),
            Face::Timeline(own) => parts.extend(drawn.timeline(own)),
        }
        parts
    }

    /// The number of the first pane that shows a drawing.
    pub(super) fn pane_of(&self, index: usize) -> Option<usize> {
        let frame = self.frame(index)?;
        let g = self.geometry();
        let mut panes = g.panes().into_iter();
        panes.position(|pane| self.frame_in(&g, &pane, frame).is_some())
    }

    fn slicer_scroll(&self, slicer: &Slicer, reach: Reach) -> f64 {
        let own = self.slicers.scrolls.get(&slicer.name).copied();
        own.unwrap_or(reach.start).clamp(0.0, reach.end())
    }

    /// Scrolls a slicer. False when it already is at that end.
    fn scroll_slicer(&mut self, index: usize, to: impl FnOnce(f64, Reach) -> f64) -> bool {
        let (Some(slicer), Some((_, _, w, h))) = (self.slicer(index), self.frame(index)) else {
            return false;
        };
        let reach = reach(slicer, &slicer_places(slicer, w as f32, h as f32));
        let old = self.slicer_scroll(slicer, reach);
        let new = to(old, reach).clamp(0.0, reach.end());
        let name = slicer.name.clone();
        self.slicers.scrolls.insert(name, new);
        (new - old).abs() > 0.01
    }
}

fn wheel(s: &mut AppState, index: usize, e: WheelEvent, tx: &mut Tx) -> bool {
    let Some(v) = view_mut(s) else { return false };
    if e.mods.cmd || e.mods.ctrl {
        return false;
    }
    let unit = v.geometry().unit();
    let is_timeline = v.slicer(index).is_some_and(Slicer::is_timeline);
    let by = if is_timeline && e.dx.abs() > e.dy.abs() {
        e.dx
    } else {
        e.dy
    };
    // At its end the sheet scrolls on.
    let moved = v.scroll_slicer(index, |old, _| old - f64::from(by) / unit);
    if moved {
        tx.settle();
        tx.wake_after(Duration::ZERO);
    }
    moved
}

/// Keys such as undo do in a slicer what they do in the cells, and Escape goes back there.
fn other_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key == Key::Escape {
        tx.focus(INPUT, false);
        return true;
    }
    (ev.mods.cmd || ev.mods.ctrl) && keys::handle(s, ev, tx)
}

fn is_press(ev: &KeyEvent) -> bool {
    ev.key == Key::Enter || ev.key == Key::Text(" ".into())
}

/// A button that also works with Enter and Space, and otherwise with the keys of the cells.
fn pressed(part: El, act: impl Fn(&mut AppState, &mut Tx) + Clone + 'static) -> El {
    let by_key = act.clone();
    part.cursor(Cursor::Pointer)
        .focusable(true)
        .on_press(act)
        .on_key_preview(move |s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
            if is_press(ev) {
                by_key(s, tx);
                return true;
            }
            other_key(s, ev, tx)
        })
}

/// Goes to another button with the arrow keys.
fn go(
    s: &mut AppState,
    index: usize,
    at: usize,
    number: usize,
    ev: &KeyEvent,
    tx: &mut Tx,
) -> bool {
    let Some(v) = view_mut(s) else { return false };
    let Some(slicer) = v.slicer(index).cloned() else {
        return false;
    };
    let (columns, count) = match &slicer.face {
        Face::Buttons(own) => (own.columns.max(1) as usize, own.items.len()),
        Face::Timeline(own) => (1, own.periods().len()),
    };
    let next = match ev.key {
        Key::Left => at.checked_sub(1),
        Key::Right => Some(at + 1),
        Key::Up => at.checked_sub(columns),
        Key::Down => Some(at + columns),
        Key::Home => Some(0),
        Key::End => count.checked_sub(1),
        _ => return other_key(s, ev, tx),
    };
    let Some(next) = next.filter(|n| *n < count) else {
        return true;
    };
    let (start, size) = match &slicer.face {
        Face::Buttons(own) => ((next / columns) as f64 * step(own), step(own)),
        Face::Timeline(_) => (next as f64 * f64::from(TILE.0), f64::from(TILE.0)),
    };
    v.scroll_slicer(index, |old, reach| {
        old.min(start).max(start + size - reach.view)
    });
    tx.focus_when_shown(button_key(index, next, number), true);
    tx.settle();
    true
}

impl Drawn<'_> {
    fn font(&self, size: f32) -> TextStyle {
        TextStyle {
            size: size * self.unit,
            ..self.t.ui_small
        }
    }

    /// A box at a place that is given in points of the sheet.
    fn at(&self, part: &str, x: f32, y: f32, w: f32, h: f32) -> El {
        let u = self.unit;
        el().key(part_key(self.index, part, self.number))
            .absolute(x * u, y * u)
            .size(w * u, h * u)
    }

    /// The buttons beside the caption.
    fn head(&self) -> Vec<El> {
        let index = self.index;
        let Some(place) = self.places.clear.filter(|_| self.can_use) else {
            return Vec::new();
        };
        let mut parts = Vec::new();
        if !self.slicer.is_timeline() {
            let is_on = self.view.takes_several(self.slicer);
            let ink = if is_on {
                self.colors.accent
            } else {
                self.colors.faint
            };
            let part = self.at("several", place.x - 20.0, place.y - 1.0, 16.0, 16.0);
            parts.push(
                pressed(part, move |s, _| toggle_several(s, index))
                    .role("switch")
                    .label("Choose several")
                    .help("Choose several")
                    .checked(is_on)
                    .center()
                    .fill(rgb(self.colors.ground))
                    .hover_fill(rgb(self.colors.edge))
                    .child(icon(&icons::SEVERAL, 13.0 * self.unit).color(rgb(ink))),
            );
        }
        if self.slicer.is_filtering() {
            let part = self.at("clear", place.x - 1.0, place.y - 1.0, 16.0, 16.0);
            let clears = move |s: &mut AppState, tx: &mut Tx| {
                // The button goes away with the filter.
                tx.focus(INPUT, false);
                clear(s, index);
            };
            parts.push(
                pressed(part, clears)
                    .role("button")
                    .label(format!("Clear the filter of {}", self.slicer.caption))
                    .help("Clear filter"),
            );
        }
        parts
    }

    /// The room for the buttons, which hides those that the pixels under it have.
    fn body(&self, label: String, top: f32) -> El {
        let index = self.index;
        let body = self.places.body;
        // The lines around the buttons reach out by half of their width.
        self.at(
            "body",
            body.x - 1.0,
            top - 1.0,
            body.w + 2.0,
            body.y + body.h - top + 2.0,
        )
        .role("group")
        .label(label)
        .clip_rounded(0.0)
        .fill(rgb(self.colors.ground))
        .on_wheel(move |s: &mut AppState, e, tx| wheel(s, index, e, tx))
    }

    fn buttons(&self, own: &Buttons) -> El {
        let (u, index, number) = (self.unit, self.index, self.number);
        let body = self.places.body;
        let reach = reach(self.slicer, &self.places);
        let is_long = reach.end() > 0.5;
        let room = if is_long { body.w - BAR - 2.0 } else { body.w };
        let scroll = self.view.slicer_scroll(self.slicer, reach);
        let columns = own.columns.max(1) as usize;
        let width = button_width(own.columns, room);
        let first = (scroll / step(own)).floor() as usize * columns;
        let last = ((scroll + reach.view) / step(own)).ceil() as usize * columns;
        let mut holder = self.body(format!("Items of {}", self.slicer.caption), body.y);
        let items = own.items.iter().enumerate();
        for (at, item) in items.take(last).skip(first) {
            let x = (at % columns) as f32 * (width + GAP) + 1.0;
            let y = ((at / columns) as f64 * step(own) - scroll) as f32 + 1.0;
            let (fill, ink) = if item.chosen {
                self.colors.chosen
            } else {
                self.colors.other
            };
            let ink = if item.empty { self.colors.faint } else { ink };
            let label = if item.empty {
                format!("{}, no data", item.text)
            } else {
                item.text.clone()
            };
            let mut part = row()
                .key(button_key(index, at, number))
                .role("button")
                .label(label)
                .checked(item.chosen)
                .absolute(x * u, y * u)
                .size(width * u, own.row_height * u)
                .center_y()
                .px(5.0 * u)
                .clip_rounded(0.0)
                .fill(rgb(fill))
                .opacity(if item.empty && item.chosen { 0.6 } else { 1.0 })
                .outline(1.0, -0.5, rgb(self.colors.edge))
                .child(
                    text(item.text.clone())
                        .font(self.font(TEXT_SIZE))
                        .color(rgb(ink))
                        .truncate(),
                );
            if self.can_use {
                let does = move |how| move |s: &mut AppState| choose(s, index, at, how);
                part = part
                    .cursor(Cursor::Pointer)
                    .focusable(true)
                    .hover_brightness(0.95)
                    .on_press(does(How::Only))
                    .on_press_with(Mods::CMD, does(How::Toggle))
                    .on_press_with(Mods::SHIFT, does(How::Through))
                    .on_key_preview(move |s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
                        if is_press(ev) {
                            let how = match (ev.mods.shift, ev.mods.cmd || ev.mods.ctrl) {
                                (true, _) => How::Through,
                                (_, true) => How::Toggle,
                                _ => How::Only,
                            };
                            choose(s, index, at, how);
                        }
                        is_press(ev) || go(s, index, at, number, ev, tx)
                    });
            }
            holder = holder.child(part);
        }
        if is_long {
            holder = holder.child(self.bar(reach, scroll));
        }
        holder
    }

    /// The bar beside or under what is too long, which can be dragged.
    fn bar(&self, reach: Reach, scroll: f64) -> El {
        let index = self.index;
        let body = self.places.body;
        let is_flat = self.slicer.is_timeline();
        let length = (reach.view * reach.view / reach.content).max(12.0);
        let way = (reach.view - length).max(1.0);
        let (at, length) = ((scroll / reach.end() * way) as f32 + 1.0, length as f32);
        let unit = f64::from(self.unit);
        let bar = if is_flat {
            self.at("bar", at, body.h - BAR + 1.0, length, BAR)
        } else {
            self.at("bar", body.w - BAR + 1.0, at, BAR, length)
        };
        bar.label("Scroll")
            .radius(BAR / 2.0 * self.unit)
            .fill(rgb(self.colors.faint))
            .on_drag(move |s: &mut AppState, d: &mut rune::Drag, tx: &mut Tx| {
                let Some(v) = view_mut(s) else { return };
                if d.phase == Phase::Down {
                    d.data = scroll as f32;
                }
                let by = f64::from(if is_flat { d.dx } else { d.dy }) / unit / way;
                let from = f64::from(d.data);
                v.scroll_slicer(index, |_, reach| from + by * reach.end());
                tx.settle();
            })
    }

    fn timeline(&self, own: &Timeline) -> Vec<El> {
        let (u, index, number) = (self.unit, self.index, self.number);
        let body = self.places.body;
        let reach = reach(self.slicer, &self.places);
        let scroll = self.view.slicer_scroll(self.slicer, reach);
        let periods = own.periods();
        let held = self.view.slicers.held.filter(|h| h.0 == index);
        let held = held.map(|(_, a, b)| a.min(b)..=a.max(b));
        let words = match &held {
            Some(held) => {
                let ends = (periods.get(*held.start()), periods.get(*held.end()));
                let chosen = ends.0.zip(ends.1).map(|(a, b)| (a.first, b.last));
                Timeline {
                    chosen,
                    ..own.clone()
                }
                .words()
            }
            None => own.words(),
        };
        let mut parts = Vec::new();
        let line = |x: f32, w: f32, part: &str| {
            row()
                .key(part_key(index, part, number))
                .absolute(x * u, (body.y - SUMMARY) * u)
                .size(w * u, SUMMARY * u)
                .center_y()
                .clip_rounded(0.0)
                .fill(rgb(self.colors.ground))
        };
        const LEVEL: f32 = 74.0;
        let label = |words: String, size: f32| {
            text(words)
                .font(self.font(size))
                .color(rgb(self.colors.text))
                .truncate()
        };
        parts.push(line(body.x, (body.w - LEVEL).max(0.0), "words").child(label(words, TEXT_SIZE)));
        let mut level = line(
            body.x + (body.w - LEVEL).max(0.0),
            LEVEL.min(body.w),
            "level",
        )
        .justify_end()
        .gap(3.0 * u)
        .child(label(own.level.name().to_uppercase(), SMALL_TEXT));
        if self.view.can_edit {
            let chevron = icon(&crate::views::base::icons::CHEVRON_DOWN, 10.0 * u);
            level = pressed(level, move |s, _| open(s, index, Choice::Level))
                .role("button")
                .label(format!("Steps: {}", own.level.name()))
                .child(chevron.color(rgb(self.colors.text)));
        }
        parts.push(level);
        let first = (scroll / f64::from(TILE.0)).floor() as usize;
        let last = ((scroll + reach.view) / f64::from(TILE.0)).ceil() as usize;
        let mut strip = self.body(format!("Days of {}", self.slicer.caption), body.y);
        for (at, period) in periods.iter().enumerate().take(last).skip(first) {
            let x = (at as f64 * f64::from(TILE.0) - scroll) as f32 + 1.0;
            let is_on = match &held {
                Some(held) => held.contains(&at),
                None => own.is_chosen(period),
            };
            let fill = if is_on {
                self.colors.accent
            } else {
                self.colors.edge
            };
            let above = period.above.clone().or_else(|| {
                let mut before = periods[..at].iter().rev();
                (at == first).then(|| before.find_map(|p| p.above.clone()))?
            });
            if let Some(above) = above {
                // The year stays in view while its first month leaves.
                let x = if at == first { 1.0 } else { x };
                strip = strip.child(
                    label(above, SMALL_TEXT)
                        .key(format!("above-{at}"))
                        .absolute(x * u, 1.0)
                        .inert(),
                );
            }
            strip = strip.child(
                label(period.text.clone(), SMALL_TEXT)
                    .key(format!("name-{at}"))
                    .absolute(x * u, LABEL * u)
                    .inert(),
            );
            let mut tile = el()
                .key(button_key(index, at, number))
                .role("button")
                .label(
                    Timeline {
                        chosen: Some((period.first, period.last)),
                        ..own.clone()
                    }
                    .words(),
                )
                .checked(is_on)
                .absolute(x * u, (2.0 * LABEL + 1.0) * u)
                .size((TILE.0 - 1.0) * u, TILE.1 * u)
                .fill(rgb(fill));
            if self.can_use {
                tile = tile
                    .cursor(Cursor::Pointer)
                    .focusable(true)
                    .on_drag(move |s: &mut AppState, d, tx| drag(s, index, x * u, d, tx))
                    .on_key_preview(move |s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
                        if is_press(ev) {
                            choose_days(s, index, at, at);
                        }
                        is_press(ev) || go(s, index, at, number, ev, tx)
                    });
            }
            strip = strip.child(tile);
        }
        if self.can_use {
            // The names above the tiles take a press too.
            strip = strip.on_drag(move |s: &mut AppState, d, tx| drag(s, index, 0.0, d, tx));
        }
        if reach.end() > 0.5 {
            strip = strip.child(self.bar(reach, scroll));
        }
        parts.push(strip);
        parts
    }
}

/// Chooses the tiles that the pointer goes over. `left` is where the pressed part starts.
fn drag(s: &mut AppState, index: usize, left: f32, d: &mut rune::Drag, tx: &mut Tx) {
    let Some(v) = view_mut(s) else { return };
    let unit = v.geometry().unit();
    let (Some(slicer), Some((_, _, w, h))) = (v.slicer(index).cloned(), v.frame(index)) else {
        return;
    };
    let Face::Timeline(own) = &slicer.face else {
        return;
    };
    let reach = reach(&slicer, &slicer_places(&slicer, w as f32, h as f32));
    let x = f64::from(left + d.x) / unit + v.slicer_scroll(&slicer, reach);
    let periods = own.periods();
    let at = (x / f64::from(TILE.0)).max(0.0) as usize;
    let at = at.min(periods.len().saturating_sub(1));
    match d.phase {
        Phase::Down => {
            // With Shift it goes on from what is chosen.
            let start = own
                .chosen
                .filter(|_| d.press_mods().shift)
                .and_then(|(first, last)| {
                    let start = periods.iter().position(|p| p.last >= first)?;
                    let end = periods.iter().rposition(|p| p.first <= last)?;
                    Some(if at < start { end } else { start })
                });
            v.slicers.held = Some((index, start.unwrap_or(at), at));
        }
        Phase::Move => {
            if let Some(held) = &mut v.slicers.held {
                held.2 = at;
            }
        }
        Phase::Up => {
            let held = v.slicers.held.take();
            if let Some((_, from, to)) = held.filter(|_| !d.cancelled()) {
                choose_days(s, index, from, to);
            }
        }
    }
    tx.settle();
}
