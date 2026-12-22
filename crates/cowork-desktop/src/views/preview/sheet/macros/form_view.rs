//! Draws the open forms of a macro: a window for each, with its controls in their places.

use cowork_office::sheets::vba::designer::{ControlKind, OleColor, ScrollBars, Surface};
use cowork_office::sheets::vba::{Act, Mouse, PartView};
use rune::{Color, El, GrowthSpec, TextStyle, Tx, col, el, icon, row, text};
use rune_kit::{ControlSize, IconButton, Kit};

use super::forms::{self, Forms, OpenForm, SCALE, form_key, part_key};
use super::{form_controls, form_lists, live, run};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout, tokens_with_accent};
use crate::views::base;
use crate::views::preview::sheet::{SheetView, rgb, view};

/// Text is a little smaller than its box, since the fonts of this app are wider than those of
/// Windows.
const TEXT_SCALE: f32 = 1.4;
const TITLE_HEIGHT: f32 = 34.0;
const STRIP_HEIGHT: f32 = 36.0;
/// What stays free around a large form.
const MARGIN: f32 = 24.0;
/// The top of a frame is as high as half of its caption, in points of the form.
const CAPTION_HEIGHT: f32 = 6.0;
/// Text on a color that is darker than this is white.
const DARK: f32 = 0.18;

/// What is the same for all parts of a form.
pub(super) struct Pen<'a> {
    pub form: &'a OpenForm,
    pub forms: &'a Forms,
    pub t: ThemeTokens,
    /// How rows that come into view are put in.
    pub growth: GrowthSpec,
}

/// Whether the maker of a form chose colors that need the light look that they were chosen for.
fn has_own_colors(form: &OpenForm) -> bool {
    let is_own = |color: OleColor| matches!(color, OleColor::Rgb(_));
    let looks = form.view.parts.iter().map(|p| &p.control.look);
    let mut looks = looks.chain([&form.view.form.look]);
    looks.any(|look| is_own(look.back_color) || is_own(look.fore_color))
}

impl Pen<'_> {
    pub fn id(&self) -> u32 {
        self.form.view.id
    }

    pub fn paint(&self, color: OleColor) -> Color {
        let t = &self.t;
        match color {
            OleColor::Rgb(parts) => rgb(parts),
            OleColor::System(1 | 4 | 10 | 11 | 12 | 15 | 22) => self.face(),
            OleColor::System(5 | 20 | 24) => t.input_bg,
            OleColor::System(13 | 2 | 29) => t.accent,
            OleColor::System(14 | 9) => t.accent_on,
            OleColor::System(16 | 21 | 0 | 3) => t.border_strong,
            OleColor::System(17 | 19) => t.text_faint,
            OleColor::System(6) => t.border,
            OleColor::System(_) => t.text_base,
        }
    }

    /// The color of a form that has none of its own.
    fn face(&self) -> Color {
        self.t.elevated_bg
    }

    /// What is behind a control. Nothing when it looks like the form.
    pub fn back(&self, part: &PartView) -> Option<Color> {
        let look = &part.control.look;
        let is_plain = look.back_color == OleColor::BUTTON_FACE;
        (look.is_opaque && !is_plain).then(|| self.paint(look.back_color))
    }

    pub fn ink(&self, part: &PartView) -> Color {
        if !part.control.is_enabled || !self.form.view.form.is_enabled {
            return self.t.text_faint;
        }
        let look = &part.control.look;
        match (look.fore_color, look.back_color) {
            // The usual color of text is for a usual background.
            (OleColor::System(_), OleColor::Rgb(back)) if look.is_opaque => {
                let back = rgb(back);
                let light = 0.2126 * back.r + 0.7152 * back.g + 0.0722 * back.b;
                if light < DARK {
                    Color::WHITE
                } else {
                    self.t.text_base
                }
            }
            (color, _) => self.paint(color),
        }
    }

    pub fn font(&self, part: &PartView) -> TextStyle {
        let font = &part.control.look.font;
        let size = (font.size * TEXT_SCALE).clamp(6.0, 200.0);
        TextStyle {
            size,
            weight: if font.is_bold() { 650.0 } else { 400.0 },
            line_height: (size * 1.25).round(),
            italic: font.is_italic,
            ..self.t.body
        }
    }

    /// Whether a person can use the control now.
    pub fn is_on(&self, part: &PartView) -> bool {
        part.control.is_enabled && self.form.view.form.is_enabled
    }

    /// The place of a control, with what all kinds have in common.
    fn frame(&self, part: &PartView, zoom: f32) -> El {
        let control = &part.control;
        let unit = SCALE * zoom;
        let (id, own) = (self.id(), part.id);
        let mut frame = row()
            .key(part_key(id, own))
            .absolute(control.left * unit, control.top * unit)
            .size(
                control.width.max(0.0) * unit,
                control.height.max(0.0) * unit,
            );
        if !control.control_tip.is_empty() {
            frame = frame.help(control.control_tip.clone());
        }
        if self.is_on(part) {
            // A text keeps the pointer to itself, for choosing letters.
            let has_buttons = !forms::is_typed(&control.kind);
            frame = self.listen(frame, part, has_buttons);
        }
        frame
    }

    /// Tells code about the pointer when it asks for that.
    fn listen(&self, mut e: El, part: &PartView, has_buttons: bool) -> El {
        let (id, own) = (self.id(), part.id);
        if part.wants_moves {
            e = e.on_pointer_move_local(move |s: &mut AppState, p, tx: &mut Tx| {
                let at = (p.x, p.y);
                forms::mouse(s, id, Some(own), Mouse::Move, (0, tx.mods()), at);
            });
        }
        if part.wants_mouse && has_buttons {
            e = e.on_secondary_press_local(move |s: &mut AppState, p, tx: &mut Tx| {
                let (held, at) = ((2, tx.mods()), (p.x, p.y));
                forms::mouse(s, id, Some(own), Mouse::Down, held, at);
                forms::mouse(s, id, Some(own), Mouse::Up, held, at);
            });
        }
        e
    }

    /// Makes something a control that is pressed, like a button or a picture.
    pub fn pressed(&self, e: El, part: &PartView, takes_focus: bool) -> El {
        let (id, own) = (self.id(), part.id);
        if !self.is_on(part) {
            return e.disabled(true);
        }
        let mut e = if part.wants_mouse {
            // The code hears of the press and the release besides the click.
            e.on_drag(move |s: &mut AppState, d, tx: &mut Tx| {
                let held = (1, d.press_mods());
                match d.phase {
                    rune::Phase::Down => {
                        forms::mouse(s, id, Some(own), Mouse::Down, held, (d.x, d.y));
                    }
                    rune::Phase::Up => {
                        forms::mouse(s, id, Some(own), Mouse::Up, held, (d.x, d.y));
                        let is_over = (0.0..=d.w).contains(&d.x) && (0.0..=d.h).contains(&d.y);
                        if is_over && !d.cancelled() {
                            forms::press(s, id, Some(own), tx);
                        }
                    }
                    rune::Phase::Move => {}
                }
            })
        } else {
            e.on_press(move |s: &mut AppState, tx: &mut Tx| forms::press(s, id, Some(own), tx))
        };
        e = e.on_double_press(move |s: &mut AppState, _: &mut Tx| {
            forms::act(s, id, Some(own), Act::DoubleClick);
        });
        self.focused(e, part, takes_focus)
    }

    /// Follows which control has the keyboard.
    pub fn focused(&self, e: El, part: &PartView, takes_focus: bool) -> El {
        if !takes_focus {
            return e.focusable(false);
        }
        let (id, own) = (self.id(), part.id);
        e.focusable(true)
            .focus_ring(layout::FOCUS_RING_WIDTH, 1.0, self.t.focus_ring)
            .on_focus_change(move |s: &mut AppState, is_on, _: &mut Tx| {
                forms::focused(s, id, Some(own), is_on);
            })
    }

    /// The controls on the form or on one of its controls.
    pub fn children(&self, parent: Option<u32>, zoom: f32) -> Vec<El> {
        let parts = self.form.view.children(parent);
        parts
            .filter(|p| p.control.is_visible)
            .map(|p| self.part(p, zoom))
            .collect()
    }

    /// An area with controls, which can be larger than what is in view.
    pub fn area(&self, parent: Option<u32>, surface: &Surface, size: (f32, f32), zoom: f32) -> El {
        let own = f32::from(surface.zoom.clamp(10, 400)) / 100.0;
        let inner = zoom * own;
        let children = self.children(parent, inner);
        let has_bar = |bars: [ScrollBars; 2]| bars.contains(&surface.scroll_bars);
        let across = has_bar([ScrollBars::Horizontal, ScrollBars::Both]);
        let down = has_bar([ScrollBars::Vertical, ScrollBars::Both]);
        let length = |has_bar: bool, full: f32, shown: f32| {
            let full = full * SCALE * inner;
            if has_bar { full.max(shown) } else { shown }
        };
        let full = (
            length(across, surface.scroll_width, size.0),
            length(down, surface.scroll_height, size.1),
        );
        let content = el().size(full.0, full.1).children(children);
        if full == size {
            return content.clip_rounded(0.0);
        }
        let key = parent.map_or_else(|| form_key(self.id()), |p| part_key(self.id(), p));
        el().key(format!("{key}-area"))
            .size(size.0, size.1)
            .scroll_xy()
            .child(content)
    }

    fn part(&self, part: &PartView, zoom: f32) -> El {
        let frame = self.frame(part, zoom);
        let size = (
            part.control.width.max(0.0) * SCALE * zoom,
            part.control.height.max(0.0) * SCALE * zoom,
        );
        match &part.control.kind {
            ControlKind::Label => form_controls::label(self, part, frame),
            ControlKind::TextBox(own) => form_controls::text_box(self, part, own, frame),
            ControlKind::ComboBox(own) => form_lists::combo_box(self, part, own, frame),
            ControlKind::ListBox(own) => form_lists::list_box(self, part, own, frame),
            ControlKind::CheckBox(own) => form_controls::choice(self, part, own, false, frame),
            ControlKind::OptionButton(own) => form_controls::choice(self, part, own, true, frame),
            ControlKind::ToggleButton(_) => form_controls::button(self, part, None, frame),
            ControlKind::CommandButton(own) => form_controls::button(self, part, Some(own), frame),
            ControlKind::Frame(surface) => self.group(part, surface, size, zoom, frame),
            ControlKind::MultiPage(own) => {
                form_controls::pages(self, part, &own.tabs, size, zoom, frame)
            }
            ControlKind::Page(_) => el(),
            ControlKind::TabStrip(own) => {
                form_controls::tab_strip(self, part, own, size, zoom, frame)
            }
            ControlKind::ScrollBar(range) => {
                form_controls::scroll_bar(self, part, range, size, frame)
            }
            ControlKind::SpinButton(range) => {
                form_controls::spinner(self, part, range, size, frame)
            }
            ControlKind::Image(fit) => form_controls::image(self, part, *fit, size, frame),
            ControlKind::Unknown(_) => form_controls::unknown(self, part, frame),
        }
    }

    /// A frame with its caption in the line around it.
    fn group(
        &self,
        part: &PartView,
        surface: &Surface,
        size: (f32, f32),
        zoom: f32,
        frame: El,
    ) -> El {
        let caption = &part.control.caption;
        let font = self.font(part);
        let top = if caption.is_empty() {
            0.0
        } else {
            CAPTION_HEIGHT * SCALE * zoom
        };
        let (id, own) = (self.id(), part.id);
        let back = self.back(part);
        let mut line = el()
            .absolute(0.0, top)
            .size(size.0, (size.1 - top).max(0.0))
            .radius(layout::RADIUS_SM)
            .border(1.0, self.t.border);
        if let Some(back) = back {
            line = line.fill(back);
        }
        let area = self.area(Some(own), surface, (size.0, (size.1 - top).max(0.0)), zoom);
        let mut group = frame
            .role("group")
            .label(caption.clone())
            .child(line)
            .child(el().absolute(0.0, top).child(area));
        if self.is_on(part) {
            group = group.on_background_press(move |s: &mut AppState, tx: &mut Tx| {
                forms::press(s, id, Some(own), tx);
            });
        }
        if caption.is_empty() {
            return group;
        }
        let y = top - font.line_px() / 2.0;
        group.child(
            row()
                .absolute(6.0, y)
                .px(4.0)
                .max_w((size.0 - 12.0).max(0.0))
                .fill(back.unwrap_or_else(|| self.paint(self.form.view.form.look.back_color)))
                .a11y_hidden()
                .child(
                    text(caption.clone())
                        .font(font)
                        .color(self.ink(part))
                        .truncate(),
                ),
        )
    }
}

/// Says whose window this is. Its words come from the macro, which could pretend to be the app.
fn strip(v: &SheetView, k: &Kit, t: &ThemeTokens) -> El {
    let run = v.live.run.as_ref();
    let words = match run {
        Some(run) => format!("Shown by {} in {}", run.kind.words(), v.name),
        None => format!("Shown by a macro in {}", v.name),
    };
    let is_stopping = run.is_some_and(|r| r.is_stopping);
    let (label, stops) = match run {
        None if v.live.is_on => ("Turn off macros", false),
        _ if is_stopping => ("Stopping…", true),
        _ => ("Stop macro", true),
    };
    let stop = base::secondary_button(label)
        .control_size(ControlSize::Small)
        .disabled(is_stopping)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            if stops {
                run::stop(s, tx);
            } else {
                live::turn_off(s, tx);
            }
        })
        .build(k)
        // Tab goes around in the form, and does not come here.
        .tab_index(-1)
        .key("macro-form-stop");
    row()
        .key("macro-form-origin")
        .w_full()
        .h(STRIP_HEIGHT)
        .px(layout::SPACE_SM)
        .gap(layout::SPACE_SM)
        .center_y()
        .fill(t.fill_soft)
        .child(
            text(words)
                .font(t.caption)
                .color(t.text_muted)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .child(stop)
}

fn title(form: &OpenForm, k: &Kit, t: &ThemeTokens) -> El {
    let id = form.view.id;
    let close = IconButton::new(k.glyph.close)
        .label("Close")
        .on_press(move |s: &mut AppState, _: &mut Tx| {
            forms::act(s, id, None, Act::Close);
        })
        .build(k)
        .tab_index(-1)
        .key(format!("{}-close", form_key(id)));
    row()
        .key("macro-form-title")
        .w_full()
        .h(TITLE_HEIGHT)
        .pl(layout::SPACE_MD)
        .pr(layout::SPACE_XS)
        .gap(layout::SPACE_SM)
        .center_y()
        .on_drag(move |s: &mut AppState, d, _: &mut Tx| forms::drag(s, id, d))
        .child(
            text(form.view.form.caption.clone())
                .font(t.label)
                .color(t.text_base)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .child(close)
}

/// The window of a form, in the middle of the spreadsheet or where it was moved to.
fn window(s: &AppState, v: &SheetView, form: &OpenForm, k: &Kit, t: &ThemeTokens) -> El {
    let id = form.view.id;
    let pen = Pen {
        form,
        forms: &v.live.forms,
        growth: s.motion_tokens().growth_spec(),
        t: if has_own_colors(form) {
            tokens_with_accent(false, s.desktop_settings.accent_palette)
        } else {
            *t
        },
    };
    let design = &form.view.form;
    let full = (
        (design.width * SCALE).clamp(80.0, 6000.0),
        (design.height * SCALE).clamp(20.0, 6000.0),
    );
    let [x, y, w, h] = match v.live.forms.room {
        // The spreadsheet was not drawn yet.
        [_, _, 0.0, _] => [0.0, 0.0, s.shell_ui.viewport_width.max(400.0), 800.0],
        room => room,
    };
    let room = (
        (s.shell_ui.viewport_width - 2.0 * MARGIN).max(200.0),
        (y + h - TITLE_HEIGHT - STRIP_HEIGHT - 2.0 * MARGIN).max(200.0),
    );
    let size = (full.0.min(room.0), full.1.min(room.1));
    // Words of a narrow form still have to say whose it is.
    let width = size.0.max(260.0);
    let height = size.1 + TITLE_HEIGHT + STRIP_HEIGHT;
    let left = (x + (w - width) / 2.0 + form.moved.0)
        .clamp(60.0 - width, (s.shell_ui.viewport_width - 60.0).max(0.0));
    let top = (y + (h - height) / 2.0 + form.moved.1).clamp(0.0, (y + h - TITLE_HEIGHT).max(0.0));
    let mut content = pen.area(None, &design.surface, full, 1.0);
    if let Some(picture) = &design.look.picture {
        let back = form_controls::picture(&pen, picture, design.surface.picture_fit, full);
        content = el().size(full.0, full.1).children(back).child(content);
    }
    if size != full {
        content = el()
            .key(format!("{}-scroll", form_key(id)))
            .size(size.0, size.1)
            .scroll_xy()
            .child(content);
    }
    let mut body = row()
        .key("macro-form-body")
        .w_full()
        .justify_center()
        .fill(pen.paint(design.look.back_color))
        .child(content);
    if design.is_enabled {
        body = body.on_background_press(move |s: &mut AppState, tx: &mut Tx| {
            forms::press(s, id, None, tx);
        });
    }
    let panel = col()
        .key(form_key(id))
        .role("dialog")
        .label(design.caption.clone())
        .absolute(left, top)
        .w(width)
        .radius(layout::RADIUS_LG)
        .clip_rounded(layout::RADIUS_LG)
        .fill(t.elevated_bg)
        .border(1.0, t.border)
        .focusable(form.view.focus.is_none())
        .on_focus_change(move |s: &mut AppState, is_on, _: &mut Tx| {
            forms::focused(s, id, None, is_on);
        })
        .on_key_preview(move |s: &mut AppState, ev, tx: &mut Tx| forms::key(s, id, ev, tx))
        .child(title(form, k, t))
        .child(body)
        .child(strip(v, k, t));
    k.elevate(panel, &k.elevation.overlay)
}

/// Adds the open forms to the window's top layer.
pub(super) fn push_forms(s: &AppState, k: &Kit, t: &ThemeTokens, layer: &mut Vec<El>) {
    let Some(v) = view(s) else { return };
    let last = v.live.forms.open.iter().rposition(|f| f.view.is_modal);
    for (at, form) in v.live.forms.open.iter().enumerate() {
        let window = window(s, v, form, k, t);
        layer.push(if Some(at) == last {
            el().key("macro-form-shade")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(t.scrim)
                .modal_trap()
                .child(window)
        } else {
            window
        });
        if let Some(control) = form.list.and_then(|id| form.view.part(id)) {
            layer.push(form_lists::open_list(s, v, form, control, k, t));
        }
    }
}

/// A small arrow, for the parts that the app has no picture for.
pub(super) fn arrow(turns: f32, color: Color) -> El {
    icon(&base::icons::CHEVRON_DOWN, 12.0)
        .color(color)
        .rotate(turns * std::f32::consts::TAU)
        .a11y_hidden()
}
