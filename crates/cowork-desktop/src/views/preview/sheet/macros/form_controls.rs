//! Draws the controls of a form that hold no list.

use cowork_office::sheets::vba::PartView;
use cowork_office::sheets::vba::designer::{
    Choice, CommandButton, Orientation, Picture, PictureAlign, PictureFit, PicturePosition,
    PictureSizeMode, Range, TabLook, TabSide, TabStrip, TabStyle, TextAlign, TextBox,
};
use rune::{
    Align, Drag, El, Phase, ScrollSpec, SurfaceFit, TextDecoration, TextEdit, Tx, col, el, icon,
    row, text,
};

use super::form_view::{Pen, arrow};
use super::forms::{self, SCALE, part_key};
use crate::state::AppState;
use crate::theme::layout;
use crate::views::base::icons;

/// Pictures have 96 dots on an inch, and points are 72 to one.
const DOT: f32 = SCALE * 0.75;
/// The size of the box or the circle that is on or off.
const MARK: f32 = 14.0;
const TAB_PADDING: f32 = 10.0;

pub(super) fn align_of(align: TextAlign) -> Align {
    match align {
        TextAlign::Left => Align::Start,
        TextAlign::Center => Align::Center,
        TextAlign::Right => Align::End,
    }
}

fn words(pen: &Pen<'_>, part: &PartView) -> El {
    let control = &part.control;
    let ink = pen.ink(part);
    let mut words = text(control.caption.replace("\r\n", "\n").replace('\r', "\n"))
        .font(pen.font(part))
        .color(ink)
        .align(align_of(control.text_align));
    let end = control.caption.len();
    if control.look.font.is_struck {
        words = words.strike(0, end, None);
    }
    if control.look.font.is_underlined {
        words = words.text_decoration(TextDecoration::underline(0..end));
    }
    if control.word_wrap {
        words.wrap()
    } else {
        words.nowrap()
    }
}

pub(super) fn label(pen: &Pen<'_>, part: &PartView, frame: El) -> El {
    let control = &part.control;
    let mut frame = frame.clip_rounded(0.0).children(content(pen, part));
    if let Some(back) = pen.back(part) {
        frame = frame.fill(back);
    }
    if control.look.has_border || control.look.special_effect.number() != 0 {
        frame = frame.border(1.0, pen.t.border);
    }
    pen.pressed(frame, part, false).role("text")
}

/// The caption with the picture beside it.
fn content(pen: &Pen<'_>, part: &PartView) -> Option<El> {
    let control = &part.control;
    let mut caption = (!control.caption.is_empty()).then(|| words(pen, part).w_full());
    let Some(look) = &control.look.picture else {
        return caption;
    };
    let Some(pixels) = pen.forms.picture(&look.bytes) else {
        return caption;
    };
    let (w, h) = pixels.size();
    let shown = el()
        .size(w as f32 * DOT, h as f32 * DOT)
        .pixels(pixels)
        .a11y_hidden();
    use PicturePosition as P;
    let is_first = !matches!(
        control.picture_position,
        P::RightTop
            | P::RightCenter
            | P::RightBottom
            | P::BelowLeft
            | P::BelowCenter
            | P::BelowRight
    );
    let is_beside = matches!(
        control.picture_position,
        P::LeftTop | P::LeftCenter | P::LeftBottom | P::RightTop | P::RightCenter | P::RightBottom
    );
    if is_beside {
        caption = caption.map(|c| c.grow(1.0).shrink().min_w(0.0));
    }
    let (first, second) = if is_first {
        (Some(shown), caption)
    } else {
        (caption, Some(shown))
    };
    let both = if is_beside { row() } else { col() };
    let both = both
        .w_full()
        .gap(4.0)
        .justify_center()
        .children(first)
        .children(second);
    Some(if is_beside {
        both.center_y()
    } else {
        both.items_center()
    })
}

/// `own` is nothing for a button that stays pressed.
pub(super) fn button(pen: &Pen<'_>, part: &PartView, own: Option<&CommandButton>, frame: El) -> El {
    let t = &pen.t;
    let is_down = own.is_none() && part.control.value == "1";
    let back = pen.back(part);
    let fill = match back {
        _ if is_down => t.pressed,
        Some(back) => back,
        None => t.fill_soft,
    };
    let is_default = own.is_some_and(|b| b.is_default);
    let edge = if is_default {
        t.border_strong
    } else {
        t.border
    };
    let mut frame = frame
        .clip_rounded(layout::RADIUS_SM)
        .px(4.0)
        .center()
        .fill(fill)
        .border(if is_default { 1.5 } else { 1.0 }, edge)
        .role("button")
        .label(part.control.caption.clone())
        .children(content(pen, part));
    if pen.is_on(part) {
        frame = frame.hover(t.hover);
    }
    if own.is_none() {
        frame = frame.checked(is_down);
    }
    pen.pressed(frame, part, own.is_none_or(|b| b.take_focus_on_click))
}

/// A check box or an option button.
pub(super) fn choice(
    pen: &Pen<'_>,
    part: &PartView,
    own: &Choice,
    is_round: bool,
    frame: El,
) -> El {
    let t = &pen.t;
    let is_on = part.control.value == "1";
    let is_mixed = part.control.value.is_empty() && own.is_triple_state;
    let radius = if is_round { MARK / 2.0 } else { 3.0 };
    let mut mark = el().size(MARK, MARK).radius(radius).center().a11y_hidden();
    let (fill, sign) = if pen.is_on(part) {
        (t.accent, t.accent_on)
    } else {
        (t.fill_soft, t.text_faint)
    };
    if !(is_on || is_mixed) {
        mark = mark.fill(t.input_bg).border(1.0, t.border_strong);
    } else {
        mark = mark.fill(fill).child(match (is_on, is_round) {
            (false, _) => el().size(8.0, 2.0).fill(sign),
            (true, true) => el().size(6.0, 6.0).radius(3.0).fill(sign),
            (true, false) => icon(&icons::CHECK, 11.0).color(sign),
        });
    }
    let caption = words(pen, part).grow(1.0).shrink().min_w(0.0);
    let (first, second) = if own.is_caption_left {
        (caption, mark)
    } else {
        (mark, caption)
    };
    let mut frame = frame
        .gap(6.0)
        .center_y()
        .role(if is_round { "radio" } else { "checkbox" })
        .label(part.control.caption.clone())
        .checked(is_on)
        .child(first)
        .child(second);
    if let Some(back) = pen.back(part) {
        frame = frame.fill(back);
    }
    pen.pressed(frame, part, true)
}

/// The field that a person types into, for text boxes and combo boxes.
pub(super) fn field(pen: &Pen<'_>, part: &PartView, edit: &TextEdit, lines: bool) -> El {
    let (id, own) = (pen.id(), part.id);
    let control = &part.control;
    let is_on = pen.is_on(part);
    let mut field = rune::text_input(edit, pen.font(part))
        .key("text")
        .label(control.name.clone())
        .color(pen.ink(part))
        .caret(pen.t.accent, pen.t.selection_bg)
        .w_full()
        .min_w(0.0)
        .align(align_of(control.text_align))
        .read_only(control.is_locked)
        .disabled(!is_on);
    if !lines {
        field = field.single_line();
    } else if !control.word_wrap {
        field = field.nowrap();
    }
    if is_on {
        field = field
            .on_edit_opt(move |s: &mut AppState| forms::field_mut(s, id, own))
            .on_input_change(move |s: &mut AppState, _: &mut Tx| forms::typed(s, id, own))
            .on_focus_change(move |s: &mut AppState, is_on, _: &mut Tx| {
                forms::focused(s, id, Some(own), is_on);
            });
    }
    field
}

/// The box around a field or a list.
pub(super) fn boxed(pen: &Pen<'_>, part: &PartView, is_focused: bool, frame: El) -> El {
    let t = &pen.t;
    let mut frame = frame.clip_rounded(layout::RADIUS_XS);
    if part.control.look.is_opaque {
        frame = frame.fill(pen.paint(part.control.look.back_color));
    }
    if is_focused {
        frame.border(layout::FOCUS_RING_WIDTH, t.focus_ring)
    } else {
        frame.border(1.0, t.border_strong)
    }
}

pub(super) fn text_box(pen: &Pen<'_>, part: &PartView, own: &TextBox, frame: El) -> El {
    let Some(edit) = pen.form.field(part.id) else {
        return frame;
    };
    let mut field = field(pen, part, edit, own.is_multi_line);
    if own.password_char.is_some() {
        field = field.secure();
    }
    let frame = boxed(pen, part, edit.focused, frame);
    if !own.is_multi_line {
        return frame.px(4.0).center_y().child(field);
    }
    let area = col()
        .key("lines")
        .w_full()
        .h_full()
        .px(4.0)
        .py(2.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(field);
    frame.child(area)
}

/// A control from another maker, whose code is never loaded.
pub(super) fn unknown(pen: &Pen<'_>, part: &PartView, frame: El) -> El {
    let t = &pen.t;
    let control = &part.control;
    let size = (
        (control.width * SCALE).max(150.0),
        (control.height * SCALE).max(26.0),
    );
    frame
        .size(size.0, size.1)
        .clip_rounded(layout::RADIUS_XS)
        .fill(t.fill_soft)
        .border(1.0, t.border)
        .px(6.0)
        .center_y()
        .role("group")
        .label(control.name.clone())
        .help("This control comes from another program, which cannot run here.")
        .child(
            text(format!("{} (not supported)", control.name))
                .font(t.caption)
                .color(t.text_muted)
                .truncate(),
        )
}

pub(super) fn picture(
    pen: &Pen<'_>,
    picture: &Picture,
    fit: PictureFit,
    size: (f32, f32),
) -> Option<El> {
    let pixels = pen.forms.picture(&picture.bytes)?;
    let (w, h) = pixels.size();
    let own = (w as f32 * DOT, h as f32 * DOT);
    let whole = el().absolute(0.0, 0.0).size(size.0, size.1).a11y_hidden();
    Some(match fit.size_mode {
        PictureSizeMode::Stretch => whole.pixels(pixels),
        PictureSizeMode::Zoom => whole.pixels_fit(pixels, SurfaceFit::Fit),
        PictureSizeMode::Clip if fit.is_tiled => whole.pixels_tile(pixels, [own.0, own.1]),
        PictureSizeMode::Clip => {
            let (x, y) = match fit.align {
                PictureAlign::TopLeft => (0.0, 0.0),
                PictureAlign::TopRight => (1.0, 0.0),
                PictureAlign::Center => (0.5, 0.5),
                PictureAlign::BottomLeft => (0.0, 1.0),
                PictureAlign::BottomRight => (1.0, 1.0),
            };
            let place = ((size.0 - own.0) * x, (size.1 - own.1) * y);
            let shown = el().absolute(place.0, place.1).size(own.0, own.1);
            whole.clip_rounded(0.0).child(shown.pixels(pixels))
        }
    })
}

pub(super) fn image(
    pen: &Pen<'_>,
    part: &PartView,
    fit: PictureFit,
    size: (f32, f32),
    frame: El,
) -> El {
    let look = &part.control.look;
    let shown = look.picture.as_ref();
    let shown = shown.and_then(|own| picture(pen, own, fit, size));
    let mut frame = frame.clip_rounded(0.0).children(shown);
    if let Some(back) = pen.back(part) {
        frame = frame.fill(back);
    }
    if look.has_border {
        frame = frame.border(1.0, pen.t.border);
    }
    let frame = pen.pressed(frame, part, false);
    frame.role("img").label(part.control.name.clone())
}

struct Tab<'a> {
    caption: &'a str,
    tip: &'a str,
    index: usize,
    is_on: bool,
}

/// How much of the control the tabs take, along the side that they are on.
fn tabs_size(pen: &Pen<'_>, part: &PartView, look: &TabLook, zoom: f32) -> f32 {
    if look.style == TabStyle::None {
        return 0.0;
    }
    let is_beside = matches!(look.side, TabSide::Left | TabSide::Right);
    let own = if is_beside {
        look.tab_width
    } else {
        look.tab_height
    };
    match own {
        own if own > 0.0 => own * SCALE * zoom,
        _ if is_beside => 72.0,
        _ => pen.font(part).line_px() + 10.0,
    }
}

/// The tabs, and what is left for the area that they belong to.
fn tabs(
    pen: &Pen<'_>,
    part: &PartView,
    look: &TabLook,
    all: Vec<Tab<'_>>,
    (size, zoom): ((f32, f32), f32),
) -> (El, [f32; 4]) {
    let t = &pen.t;
    let (id, own) = (pen.id(), part.id);
    let thick = tabs_size(pen, part, look, zoom);
    let is_beside = matches!(look.side, TabSide::Left | TabSide::Right);
    let (bar, rest) = match look.side {
        TabSide::Top => (
            [0.0, 0.0, size.0, thick],
            [0.0, thick, size.0, size.1 - thick],
        ),
        TabSide::Bottom => (
            [0.0, size.1 - thick, size.0, thick],
            [0.0, 0.0, size.0, size.1 - thick],
        ),
        TabSide::Left => (
            [0.0, 0.0, thick, size.1],
            [thick, 0.0, size.0 - thick, size.1],
        ),
        TabSide::Right => (
            [size.0 - thick, 0.0, thick, size.1],
            [0.0, 0.0, size.0 - thick, size.1],
        ),
    };
    let mut strip = if is_beside { col() } else { row() }
        .key(format!("{}-tabs", part_key(id, own)))
        .role("tablist")
        .absolute(bar[0], bar[1])
        .size(bar[2].max(0.0), bar[3].max(0.0))
        .gap(2.0);
    if !is_beside {
        strip = strip.scroll_x();
    }
    if thick == 0.0 {
        return (strip, rest);
    }
    for tab in all {
        let is_open = look.selected == Some(tab.index);
        let mut e = row()
            .key(format!("{}-tab-{}", part_key(id, own), tab.index))
            .role("tab")
            .label(tab.caption.to_owned())
            .checked(is_open)
            .px(TAB_PADDING)
            .center_y()
            .radius(layout::RADIUS_XS)
            .child(
                text(tab.caption.to_owned())
                    .font(pen.font(part))
                    .color(if tab.is_on {
                        pen.ink(part)
                    } else {
                        t.text_faint
                    })
                    .truncate(),
            );
        e = if is_beside {
            e.w_full()
        } else if look.tab_width > 0.0 {
            e.w(look.tab_width * SCALE * zoom).h_full()
        } else {
            e.h_full()
        };
        if is_open {
            e = e.fill(t.fill_soft).border(1.0, t.border);
        }
        if look.shows_tips && !tab.tip.is_empty() {
            e = e.help(tab.tip.to_owned());
        }
        if tab.is_on && pen.is_on(part) {
            let index = tab.index;
            e = e
                .hover(t.hover)
                .on_press(move |s: &mut AppState, _: &mut Tx| {
                    forms::act(
                        s,
                        id,
                        Some(own),
                        cowork_office::sheets::vba::Act::Tab(index),
                    );
                });
            // The keyboard is with all of them together, and arrow keys go from one to the next.
            e = pen.focused(e, part, is_open);
        }
        strip = strip.child(e);
    }
    (strip, rest.map(|n| n.max(0.0)))
}

fn tab_area([x, y, w, h]: [f32; 4], pen: &Pen<'_>) -> El {
    el().absolute(x, y)
        .size(w, h)
        .radius(layout::RADIUS_XS)
        .border(1.0, pen.t.border)
}

pub(super) fn pages(
    pen: &Pen<'_>,
    part: &PartView,
    look: &TabLook,
    size: (f32, f32),
    zoom: f32,
    frame: El,
) -> El {
    let pages: Vec<&PartView> = pen.form.view.children(Some(part.id)).collect();
    let all = pages.iter().enumerate();
    let all = all
        .filter(|(_, p)| p.control.is_visible)
        .map(|(index, p)| Tab {
            caption: &p.control.caption,
            tip: &p.control.control_tip,
            index,
            is_on: p.control.is_enabled,
        });
    let (strip, rest) = tabs(pen, part, look, all.collect(), (size, zoom));
    let open = look.selected.and_then(|at| pages.get(at).copied());
    let area = open.and_then(|page| {
        let surface = page.control.kind.surface()?;
        Some(pen.area(Some(page.id), surface, (rest[2], rest[3]), zoom))
    });
    let mut content = tab_area(rest, pen).children(area);
    if let Some(back) = open.and_then(|page| pen.back(page)) {
        content = content.fill(back);
    }
    frame.child(strip).child(content)
}

pub(super) fn tab_strip(
    pen: &Pen<'_>,
    part: &PartView,
    own: &TabStrip,
    size: (f32, f32),
    zoom: f32,
    frame: El,
) -> El {
    let all = own.tabs.iter().enumerate();
    let all = all
        .filter(|(_, tab)| tab.is_visible)
        .map(|(index, tab)| Tab {
            caption: &tab.caption,
            tip: &tab.control_tip,
            index,
            is_on: tab.is_enabled,
        });
    let (strip, rest) = tabs(pen, part, &own.look, all.collect(), (size, zoom));
    frame.child(tab_area(rest, pen)).child(strip)
}

fn is_upright(range: &Range, size: (f32, f32)) -> bool {
    match range.orientation {
        Orientation::Vertical => true,
        Orientation::Horizontal => false,
        Orientation::Auto => size.1 >= size.0,
    }
}

/// A button that steps a value, again and again while it is held.
fn stepper(pen: &Pen<'_>, part: &PartView, is_up: bool, turns: f32) -> El {
    let (id, own) = (pen.id(), part.id);
    let t = &pen.t;
    let name = if is_up { "up" } else { "down" };
    let e = el()
        .key(format!("{}-{name}", part_key(id, own)))
        .center()
        .fill(t.fill_soft)
        .child(arrow(turns, pen.ink(part)));
    if !pen.is_on(part) {
        return e.disabled(true);
    }
    e.hover(t.hover)
        .role("button")
        .label(if is_up { "More" } else { "Less" })
        .focusable(false)
        .on_drag(move |s: &mut AppState, d, tx: &mut Tx| match d.phase {
            Phase::Down => forms::hold(s, id, own, is_up, tx),
            Phase::Up => forms::let_go(s),
            Phase::Move => {}
        })
}

pub(super) fn spinner(
    pen: &Pen<'_>,
    part: &PartView,
    range: &Range,
    size: (f32, f32),
    frame: El,
) -> El {
    let is_upright = is_upright(range, size);
    let (up, down) = if is_upright { (0.5, 0.0) } else { (0.75, 0.25) };
    let up = stepper(pen, part, true, up).grow(1.0);
    let down = stepper(pen, part, false, down).grow(1.0);
    let both = if is_upright {
        let both = col().w_full().h_full();
        frame.child(both.child(up.w_full()).child(down.w_full()))
    } else {
        frame.child(down.h_full()).child(up.h_full())
    };
    let both = both
        .clip_rounded(layout::RADIUS_XS)
        .border(1.0, pen.t.border)
        .role("spinbutton")
        .label(part.control.name.clone())
        .a11y_value(range.value.to_string());
    pen.focused(both, part, pen.is_on(part))
}

/// The length of the thumb of a scroll bar, and how far it can go.
fn thumb(range: &Range, length: f32) -> (f32, f32) {
    let count = (f64::from(range.max) - f64::from(range.min)).abs();
    let page = f64::from(range.large_change.max(1));
    let share = if range.is_thumb_proportional && count > 0.0 {
        (page / (count + page)) as f32
    } else {
        0.0
    };
    let size = (length * share).max(14.0).min(length);
    (size, length - size)
}

fn value_at(range: &Range, share: f32) -> i32 {
    let (min, max) = (f64::from(range.min), f64::from(range.max));
    (min + (max - min) * f64::from(share.clamp(0.0, 1.0))).round() as i32
}

fn share_of(range: &Range) -> f32 {
    let (min, max) = (f64::from(range.min), f64::from(range.max));
    if min == max {
        return 0.0;
    }
    (((f64::from(range.value) - min) / (max - min)) as f32).clamp(0.0, 1.0)
}

/// Moves the thumb of a scroll bar with the pointer, or by a page with a click beside it.
fn drag_thumb(s: &mut AppState, (id, own): (u32, u32), range: &Range, upright: bool, d: &mut Drag) {
    let (at, length) = if upright { (d.y, d.h) } else { (d.x, d.w) };
    let (size, room) = thumb(range, length);
    if d.phase == Phase::Down {
        let start = share_of(range) * room;
        if (start..=start + size).contains(&at) {
            d.data = at - start;
        } else {
            d.data = -1.0;
            let is_back = at < start;
            let step = range.large_change.max(1);
            let is_less = is_back == (range.min <= range.max);
            let value = if is_less {
                range.value.saturating_sub(step)
            } else {
                range.value.saturating_add(step)
            };
            forms::slide(s, id, own, value, false);
        }
        return;
    }
    if d.data < 0.0 {
        return;
    }
    let share = if room > 0.0 {
        (at - d.data) / room
    } else {
        0.0
    };
    let value = if d.cancelled() {
        range.value
    } else {
        value_at(range, share)
    };
    let is_moving = d.phase == Phase::Move;
    if !is_moving || value != range.value {
        forms::slide(s, id, own, value, is_moving);
    }
}

pub(super) fn scroll_bar(
    pen: &Pen<'_>,
    part: &PartView,
    range: &Range,
    size: (f32, f32),
    frame: El,
) -> El {
    let t = &pen.t;
    let upright = is_upright(range, size);
    let (thick, long) = if upright { size } else { (size.1, size.0) };
    let step = thick.min(long / 3.0);
    let track = (long - 2.0 * step).max(0.0);
    let (length, room) = thumb(range, track);
    let start = share_of(range) * room;
    let mut knob = el().radius(layout::RADIUS_XS).fill(t.border_strong);
    let mut middle = el().key(format!("{}-track", part_key(pen.id(), part.id)));
    let (less, more);
    if upright {
        knob = knob
            .absolute(3.0, start)
            .size((thick - 6.0).max(2.0), length);
        middle = middle.size(thick, track);
        (less, more) = (0.5, 0.0);
    } else {
        knob = knob
            .absolute(start, 3.0)
            .size(length, (thick - 6.0).max(2.0));
        middle = middle.size(track, thick);
        (less, more) = (0.25, 0.75);
    }
    middle = middle.child(knob);
    if pen.is_on(part) {
        let (ids, range) = ((pen.id(), part.id), range.clone());
        middle = middle.on_drag(move |s: &mut AppState, d, _: &mut Tx| {
            // The value that is known when the pointer moves counts, not the one from its press.
            let now = forms::range_of(s, ids).unwrap_or_else(|| range.clone());
            drag_thumb(s, ids, &now, upright, d);
        });
    }
    let square = |e: El| {
        if upright {
            e.size(thick, step)
        } else {
            e.size(step, thick)
        }
    };
    let parts = [
        square(stepper(pen, part, false, less)),
        middle,
        square(stepper(pen, part, true, more)),
    ];
    let all = if upright { col() } else { row() };
    let bar = frame
        .child(all.children(parts))
        .clip_rounded(layout::RADIUS_XS)
        .fill(t.fill_soft)
        .border(1.0, t.border_muted)
        .role("slider")
        .label(part.control.name.clone())
        .a11y_value(range.value.to_string());
    pen.focused(bar, part, pen.is_on(part))
}
