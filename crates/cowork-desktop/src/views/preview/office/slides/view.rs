//! What surrounds the slide: toolbar, slide list, speaker notes, and menus.
use std::borrow::Cow;
use std::ops::Range;
use std::path::Path;

use cowork_office::render::text::Align as TextAlign;
use cowork_office::slides::Files;
use rune::{
    Align, Color, Cursor, El, FileDialogOptions, Icon, Mark, Mods, ScrollSpec, Side, SurfaceFit,
    Tx, col, el, row, text, text_input,
};
use rune_kit::{ControlSize, Kit};
use serde_json::{Value, json};

use super::effects::{self, Choice};
use super::worker::Goal;
use super::{DeckEditor, OfficeEditor, Reach, canvas, clipboard, keys, media, show, with};
use crate::state::AppState;
use crate::theme::ThemeTokens;
use crate::views::base::{
    MenuRow, ToolbarButton, Trailing, anchored_menu, ghost_button, hairline, menu_card,
    menu_separator, push_context_menu_at, vertical_hairline,
};
use crate::views::chat::icons as chat_icons;
use crate::views::preview::office::view::{REDO, UNDERLINE, UNDO, notice, save_buttons};
use crate::views::preview::presentation::slide_color;

macro_rules! line_icon {
    ($seen:vis $name:ident, $id:literal, $paths:literal) => {
        $seen static $name: Icon = Icon {
            name: $id,
            view: 24.0,
            body: concat!(
                r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#,
                $paths,
                "</g>"
            ),
        };
    };
}

line_icon!(pub(in crate::views::preview) PLAY, "slides-play", r#"<path d="M7 4.5v15l12-7.5z"/>"#);
line_icon!(
    TEXT_COLOR,
    "slides-text-color",
    r#"<path d="m7 15 5-12 5 12M9 11h6M5 20h14"/>"#
);
line_icon!(
    FILL,
    "slides-fill",
    r#"<path d="m11 3-8 8 7 7 8-8-7-7M5 11h12M20 15s-2 2.5-2 4a2 2 0 0 0 4 0c0-1.5-2-4-2-4z"/>"#
);
line_icon!(
    OUTLINE,
    "slides-outline",
    r#"<rect x="4" y="4" width="16" height="16" rx="2" stroke-dasharray="4 3"/>"#
);
line_icon!(
    ALIGN_LEFT,
    "slides-align-left",
    r#"<path d="M4 6h16M4 12h10M4 18h13"/>"#
);
line_icon!(
    ALIGN_CENTER,
    "slides-align-center",
    r#"<path d="M4 6h16M7 12h10M6 18h12"/>"#
);
line_icon!(
    ALIGN_RIGHT,
    "slides-align-right",
    r#"<path d="M4 6h16M10 12h10M7 18h13"/>"#
);
line_icon!(
    LAYERS,
    "slides-layers",
    r#"<path d="m12 3 9 5-9 5-9-5 9-5M3 13l9 5 9-5"/>"#
);

line_icon!(
    MOTION,
    "slides-motion",
    r#"<path d="m14 4 2.2 5.3L21.5 11.5l-5.3 2.2L14 19l-2.2-5.3-5.3-2.2 5.3-2.2L14 4M3 5h3M2 17h4"/>"#
);

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Menu {
    Layout,
    Insert,
    Font,
    Size,
    Align,
    TextColor,
    Fill,
    Line,
    Arrange,
    /// A menu of the panel for animations.
    Motion(Choice),
    /// The menu of a slide in the list, at a window point.
    Slide(f32, f32),
    /// The menu of the selected shapes, or of an empty place on the slide.
    Shape(f32, f32),
}

impl Menu {
    fn anchor(self) -> String {
        if let Self::Motion(choice) = self {
            return choice.anchor();
        }
        format!("slides-menu-{self:?}")
    }
}

const FONTS: [&str; 12] = [
    "Aptos",
    "Arial",
    "Calibri",
    "Cambria",
    "Courier New",
    "Georgia",
    "Helvetica Neue",
    "Tahoma",
    "Times New Roman",
    "Trebuchet MS",
    "Verdana",
    "Garamond",
];
const SIZES: [u32; 14] = [10, 12, 14, 16, 18, 20, 24, 28, 32, 40, 48, 60, 72, 96];
const SHAPES: [(&str, &str); 8] = [
    ("Rectangle", "rect"),
    ("Rounded rectangle", "roundRect"),
    ("Oval", "ellipse"),
    ("Triangle", "triangle"),
    ("Arrow", "rightArrow"),
    ("Chevron", "chevron"),
    ("Star", "star5"),
    ("Speech bubble", "wedgeRoundRectCallout"),
];
const THEME_COLORS: [&str; 10] = [
    "background1",
    "text1",
    "background2",
    "text2",
    "accent1",
    "accent2",
    "accent3",
    "accent4",
    "accent5",
    "accent6",
];
const SHADES: [&str; 4] = ["", " lighter 60%", " lighter 30%", " darker 25%"];
const FIXED_COLORS: [&str; 10] = [
    "#C00000", "#FF0000", "#FFC000", "#FFFF00", "#92D050", "#00B050", "#00B0F0", "#0070C0",
    "#002060", "#7030A0",
];

/// Runs a command from a button or menu, and puts the focus back where it belongs.
pub(super) fn run<R>(
    work: impl Fn(&mut DeckEditor) -> R + 'static,
) -> impl Fn(&mut AppState, &mut Tx) + 'static {
    move |s, tx| {
        let is_typing = with(s, |e| {
            e.menu = None;
            work(e);
            if e.rehearsal.is_some() {
                tx.wake_at(tx.clock());
            }
            e.typing.is_some()
        });
        keys::focus(is_typing == Some(true), tx);
        tx.scroll_into_view_in(
            "slides-list",
            format!("slides-thumb-{}", with(s, |e| e.index()).unwrap_or(0)),
        );
    }
}

/// Cuts, copies, or pastes from a menu.
fn use_clipboard(
    work: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> impl Fn(&mut AppState, &mut Tx) + 'static {
    let close = run(|_| ());
    move |s, tx| {
        work(s, tx);
        close(s, tx);
    }
}

fn open_menu(menu: Menu) -> impl Fn(&mut AppState) + 'static {
    move |s| {
        with(s, |e| {
            // Menus show how the text at the caret looks, with everything typed so far.
            e.commit_typing();
            e.menu = (e.menu != Some(menu)).then_some(menu);
        });
    }
}

impl DeckEditor {
    /// A place in the middle of the slide for something new.
    pub(super) fn middle(&self, width: f32, height: f32) -> Value {
        let (w, h) = self.now.deck.size();
        let (width, height) = (width * w, height * h);
        json!({
            "slide": self.slide,
            "x": (w - width) / 2.0,
            "y": (h - height) / 2.0,
            "width": width,
            "height": height
        })
    }

    pub(super) fn add_text_box(&mut self) {
        if !self.finish_editing() {
            return;
        }
        let mut op = self.middle(0.4, 0.1);
        op["op"] = "add_text_box".into();
        op["text"] = "".into();
        // Without a height the box grows with its text.
        op.as_object_mut().map(|op| op.remove("height"));
        self.select_new(vec![op]);
        if let [id] = self.selected.as_slice() {
            self.begin_typing(&id.clone(), None, true);
        }
    }

    pub(super) fn add_shape(&mut self, geometry: &str) {
        if !self.finish_editing() {
            return;
        }
        let mut op = self.middle(0.2, 0.22);
        op["op"] = "add_shape".into();
        op["geometry"] = geometry.into();
        self.select_new(vec![op]);
    }

    fn add_line(&mut self, has_arrow: bool) {
        if !self.finish_editing() {
            return;
        }
        let (w, h) = self.now.deck.size();
        let mut op = json!({
            "op": "add_line", "slide": self.slide,
            "x1": w * 0.35, "y1": h / 2.0, "x2": w * 0.65, "y2": h / 2.0
        });
        if has_arrow {
            op["end_arrow"] = "triangle".into();
        }
        self.select_new(vec![op]);
    }

    pub(super) fn add_table(&mut self) {
        if !self.finish_editing() {
            return;
        }
        let mut op = self.middle(0.7, 0.36);
        op["op"] = "add_table".into();
        op["rows"] = json!(vec![vec![""; 4]; 4]);
        self.select_new(vec![op]);
    }

    fn add_chart(&mut self, kind: &str) {
        if !self.finish_editing() {
            return;
        }
        let mut op = self.middle(0.6, 0.6);
        op["op"] = "add_chart".into();
        op["type"] = kind.into();
        op["categories"] = json!(["Q1", "Q2", "Q3", "Q4"]);
        op["series"] = if kind == "pie" {
            json!([{ "name": "Share", "values": [40, 30, 20, 10] }])
        } else {
            json!([
                { "name": "Series 1", "values": [4, 5, 7, 8] },
                { "name": "Series 2", "values": [3, 4, 4, 6] }
            ])
        };
        self.select_new(vec![op]);
    }

    pub(super) fn place_picture(&mut self, path: &Path, bytes: Result<Vec<u8>, String>) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let bytes = match bytes {
            Ok(bytes) => bytes,
            Err(message) => {
                self.error = Some(format!("Could not add {name}. {message}"));
                return;
            }
        };
        if !self.finish_editing() {
            return;
        }
        let op = json!({ "op": "add_picture", "slide": self.slide, "path": name });
        let files = Files::from([(name.into_owned(), bytes)]);
        if let Some(done) = self.edit_with(Reach::Slide, "", vec![op], &files) {
            self.selected = done[0]["shape"]
                .as_str()
                .map(str::to_owned)
                .into_iter()
                .collect();
        }
    }

    /// Sets the fill or outline of the selected shapes, or the background when none is selected.
    pub(super) fn paint(&mut self, menu: Menu, color: &str) {
        if menu == Menu::TextColor {
            return self.format(json!({ "color": color }));
        }
        if matches!(menu, Menu::Motion(_)) {
            return self.change_effect_color(color);
        }
        if !self.commit_typing() {
            return;
        }
        let operations = if self.selected.is_empty() {
            vec![json!({ "op": "set_background", "slide": self.slide, "fill": color })]
        } else {
            let field = if menu == Menu::Fill { "fill" } else { "line" };
            let shapes = self.selected.iter();
            shapes
                .map(|id| {
                    json!({
                        "op": "format_shape", "slide": self.slide, "shape": id, field: color
                    })
                })
                .collect()
        };
        self.edit(Reach::Slide, operations);
    }

    fn turn_right(&mut self) {
        let operations = self
            .selected
            .iter()
            .filter_map(|id| self.shape(id))
            .map(|s| {
                json!({
                    "op": "set_position", "slide": self.slide, "shape": s.id,
                    "rotation": s.rotation + 90.0
                })
            })
            .collect();
        self.edit(Reach::Slide, operations);
    }
}

fn choose_picture(s: &mut AppState, tx: &mut Tx) {
    with(s, |e| e.menu = None);
    let options = FileDialogOptions {
        title: "Add a picture".into(),
        filters: vec![(
            "Pictures".into(),
            clipboard::PICTURES.map(String::from).to_vec(),
        )],
        ..Default::default()
    };
    tx.open_file(options, |s: &mut AppState, answer, _| {
        with(s, |e| match answer {
            Ok(Some(path)) => e.load(path, Goal::Slide),
            Ok(None) => {}
            Err(err) => e.error = Some(format!("Could not choose a picture. {err}")),
        });
    });
}

fn toolbar(e: &DeckEditor, k: &Kit, t: &ThemeTokens) -> El {
    let has_slide = e.part().is_some();
    let has_shapes = !e.selected.is_empty();
    let has_text = e.typing.is_some() || !e.text_shapes().is_empty();
    let look = e.look();
    let label = |label: String, menu: Menu, off: bool| {
        ghost_button(label)
            .control_size(ControlSize::Small)
            .expanded(e.menu == Some(menu))
            .disabled(off)
            .on_press(open_menu(menu))
            .build(k)
            .key(menu.anchor())
    };
    let glyph = |icon: &'static Icon, name: &str, menu: Menu, off: bool| {
        ToolbarButton::new(icon, name)
            .open(e.menu == Some(menu))
            .disabled(off)
            .on_click(open_menu(menu))
            .build(k, t)
            .key(menu.anchor())
    };
    let sep = || el().w(1.0).h(16.0).mx(3.0).fill(t.border_muted);
    let mut bar = row()
        .key("slides-toolbar")
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(2.0)
        .px(8.0)
        .py(5.0);
    for (icon, name, shortcut, back, off) in [
        (
            &UNDO,
            "Undo",
            "cmd+z",
            true,
            e.undo.is_empty() && !e.is_dirty(),
        ),
        (&REDO, "Redo", "cmd+shift+z", false, e.redo.is_empty()),
    ] {
        bar = bar.child(
            ToolbarButton::new(icon, name)
                .shortcut(shortcut)
                .disabled(off)
                .on_click_tx(run(move |e| e.step(back)))
                .build(k, t)
                .key(format!("slides-{name}")),
        );
    }
    bar = bar
        .child(sep())
        .child(label("Slide".into(), Menu::Layout, false))
        .child(label("Insert".into(), Menu::Insert, !has_slide))
        .child(sep())
        .child(label(
            look.map_or("Font".into(), |(l, _)| l.font.clone()),
            Menu::Font,
            !has_text,
        ))
        .child(label(
            look.map_or("Size".into(), |(l, _)| format!("{}", l.size)),
            Menu::Size,
            !has_text,
        ));
    for (icon, name, field, shortcut, mark) in [
        (&chat_icons::BOLD, "Bold", "bold", "cmd+b", Mark::Bold),
        (
            &chat_icons::ITALIC,
            "Italic",
            "italic",
            "cmd+i",
            Mark::Italic,
        ),
        (
            &UNDERLINE,
            "Underline",
            "underline",
            "cmd+u",
            Mark::Underline,
        ),
    ] {
        bar = bar.child(
            ToolbarButton::new(icon, name)
                .shortcut(shortcut)
                .disabled(!has_text)
                .toggled(canvas::has_mark(e, &mark))
                .on_click_tx(run(move |e| e.toggle(field)))
                .build(k, t)
                .key(format!("slides-{name}")),
        );
    }
    let align = match look.and_then(|(_, p)| p.map(|p| p.align)) {
        Some(TextAlign::Center) => &ALIGN_CENTER,
        Some(TextAlign::Right) => &ALIGN_RIGHT,
        _ => &ALIGN_LEFT,
    };
    let fill = if has_shapes {
        "Fill"
    } else {
        "Slide background"
    };
    bar.child(glyph(&TEXT_COLOR, "Text color", Menu::TextColor, !has_text))
        .child(glyph(align, "Paragraph", Menu::Align, !has_text))
        .child(sep())
        .child(glyph(&FILL, fill, Menu::Fill, !has_slide))
        .child(glyph(&OUTLINE, "Outline", Menu::Line, !has_shapes))
        .child(glyph(&LAYERS, "Arrange", Menu::Arrange, !has_shapes))
        .child(el().grow(1.0))
        // These two stay together when the buttons need a second line.
        .child(
            row()
                .gap(2.0)
                .child(
                    ToolbarButton::new(&MOTION, "Animations and transitions")
                        .disabled(!has_slide)
                        .toggled(e.panel.is_open)
                        .on_click_tx(effects::toggle)
                        .build(k, t)
                        .key("slides-motion-toggle"),
                )
                .child(
                    ToolbarButton::new(&PLAY, "Present from this slide")
                        .disabled(!has_slide)
                        .on_click_tx(show::begin)
                        .build(k, t)
                        .key("slides-present"),
                ),
        )
}

const THUMB_WIDTH: f32 = 104.0;

fn thumb(e: &DeckEditor, index: usize, t: &ThemeTokens) -> El {
    let Some(slide) = e.now.slides.get(index) else {
        return el();
    };
    let size = e.now.deck.size();
    let is_open = slide.id == e.slide;
    let is_picked = !is_open && e.is_picked(&slide.id);
    let is_hidden = e.is_hidden(index);
    let mut picture = el()
        .w(THUMB_WIDTH)
        .h(THUMB_WIDTH * size.1 / size.0)
        .fill(t.card_bg)
        .opacity(if is_hidden { 0.4 } else { 1.0 });
    if let Some(drawn) = e.thumbs.get(&slide.id) {
        picture = picture.pixels_fit(&drawn.pixels, SurfaceFit::Stretch);
    }
    // The frame goes on top, because the picture fills its own box to the edge.
    picture = picture.child(
        el().absolute(-2.0, -2.0)
            .size(THUMB_WIDTH + 4.0, THUMB_WIDTH * size.1 / size.0 + 4.0)
            .radius(3.0)
            .border(
                if is_open || is_picked { 2.0 } else { 1.0 },
                if is_open || is_picked {
                    t.accent
                } else {
                    t.border
                },
            )
            .inert(),
    );
    row()
        .key(format!("slides-thumb-{index}"))
        .w_full()
        .items_start()
        .gap(5.0)
        .px(6.0)
        .py(6.0)
        .fill(if is_picked {
            t.fill_soft
        } else {
            Color::TRANSPARENT
        })
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .checked(is_open)
        .label(format!(
            "Slide {} of {}{}{}",
            index + 1,
            e.count(),
            if is_picked { ", selected" } else { "" },
            if is_hidden { ", hidden" } else { "" }
        ))
        .on_press(move |s: &mut AppState, tx: &mut Tx| keys::choose_slide(s, index, tx))
        .on_press_with(Mods::SHIFT, move |s: &mut AppState, tx: &mut Tx| {
            with(s, |e| e.pick_slide(index, true));
            keys::focus(false, tx);
        })
        .on_press_with(Mods::CMD, move |s: &mut AppState, tx: &mut Tx| {
            with(s, |e| e.pick_slide(index, false));
            keys::focus(false, tx);
        })
        .on_secondary_press(move |s: &mut AppState, at, _| {
            with(s, |e| {
                let is_picked = e.id_at(index).is_some_and(|id| e.is_picked(&id));
                if is_picked {
                    e.selected.clear();
                } else {
                    e.choose_slide(index);
                }
                e.menu = Some(Menu::Slide(at.x, at.y));
            });
        })
        .child(
            text(format!("{}", index + 1))
                .font(t.caption)
                .color(if is_open { t.accent } else { t.text_muted })
                .w(16.0)
                .align(Align::End),
        )
        .child(picture)
}

/// Asks for the pictures of the slides that came into view. A worker draws them and then wakes the
/// app, except in a scene.
fn show_rows(s: &mut AppState, rows: Range<usize>) -> bool {
    let is_new = s.preview_ui.office.as_deref().is_some_and(|e| {
        let deck = e.deck.as_deref();
        deck.is_some_and(|d| d.rows != rows)
    });
    if is_new {
        with(s, |e| e.rows = rows);
    }
    is_new && s.scene_mode
}

fn slide_list(s: &AppState, e: &DeckEditor, k: &Kit, t: &ThemeTokens) -> El {
    let size = e.now.deck.size();
    let tokens = *t;
    k.scroll_bar(
        col()
            .key("slides-list")
            .w(THUMB_WIDTH + 38.0)
            .h_full()
            .min_h(0.0)
            .py(4.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(
                col()
                    .w_full()
                    .growth(s.motion_tokens().growth_spec())
                    .virtual_rows(
                        e.count(),
                        THUMB_WIDTH * size.1 / size.0 + 12.0,
                        |_: &AppState, i| Cow::Owned(format!("slides-thumb-{i}")),
                        move |s: &AppState, i| {
                            let office = s.preview_ui.office.as_deref();
                            office
                                .and_then(|e| e.deck.as_deref())
                                .map_or_else(el, |e| thumb(e, i, &tokens))
                        },
                    )
                    .on_visible_rows(show_rows),
            ),
    )
}

fn notes(e: &DeckEditor, t: &ThemeTokens) -> El {
    col()
        .key("slides-notes-pane")
        .w_full()
        .h(76.0)
        .min_h(0.0)
        .px(12.0)
        .py(8.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            text_input(&e.notes, t.body)
                .key("slides-notes")
                .label("Speaker notes")
                .placeholder("Add speaker notes…", t.text_faint)
                .color(t.text_base)
                .caret(t.accent, t.selection_bg)
                .w_full()
                .min_w(0.0)
                .min_h(56.0)
                .return_inserts_newline(true)
                .on_edit(|s: &mut AppState| {
                    let office = s.preview_ui.office.as_deref_mut();
                    match office.and_then(|e| e.deck.as_deref_mut()) {
                        Some(e) => &mut e.notes,
                        None => &mut s.preview_ui.retired_field,
                    }
                })
                .on_input_key(|s: &mut AppState, ev, tx| {
                    ev.is_command('s') && super::super::handle_key(s, ev, tx)
                })
                .on_focus_change(|s: &mut AppState, has_focus, _| {
                    if has_focus {
                        with(s, DeckEditor::finish_typing);
                    } else {
                        with(s, DeckEditor::keep_notes);
                    }
                }),
        )
}

pub(in super::super) fn render(
    s: &AppState,
    office: &OfficeEditor,
    e: &DeckEditor,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let mut pane = col()
        .key("office-editor")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(t.panel_bg)
        .child(toolbar(e, k, t))
        .child(hairline(t));
    if let Some(question) = super::super::older::question(office, k, t) {
        pane = pane.child(question);
    } else if office.leave.is_some() || office.error.is_some() {
        pane = pane.child(notice(office, k, t));
    } else if let Some(old) = &office.old {
        pane = pane.children(super::super::older::banner(old, &office.path, k, t));
    }
    if let Some(message) = &e.error {
        pane = pane.child(
            row()
                .key("slides-error")
                .w_full()
                .items_center()
                .gap(8.0)
                .px(12.0)
                .py(6.0)
                .fill(t.fill_soft)
                .child(
                    text(message.as_str())
                        .font(t.ui_small)
                        .color(t.danger)
                        .wrap()
                        .min_w(0.0)
                        .grow(1.0),
                )
                .child(
                    ghost_button("Dismiss")
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut AppState| {
                            with(s, |e| e.error = None);
                        })
                        .build(k),
                ),
        );
    }
    let stage = col()
        .key("slides-stage")
        .grow(1.0)
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .padding(28.0)
        .center()
        .fill(t.sidebar_bg);
    let stage = if e.part().is_some() {
        stage.child(canvas::canvas(e, k, t))
    } else {
        stage.child(
            text("This presentation has no slides yet.")
                .font(t.body)
                .color(t.text_muted),
        )
    };
    let work = col()
        .key("slides-work")
        .grow(1.0)
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(stage)
        .child(hairline(t))
        .child(notes(e, t));
    // The button says it while the file is being saved.
    let status = if office.busy() {
        ""
    } else if e.is_dirty() {
        "Unsaved changes"
    } else {
        office.outcome
    };
    let place = match e.selected.as_slice() {
        [id] => e.shape(id).map(|s| s.name.clone()).unwrap_or_default(),
        [] => match e.chosen_slides().len() {
            0 | 1 => String::new(),
            many => format!("{many} slides selected"),
        },
        many => format!("{} shapes", many.len()),
    };
    let place = if place.is_empty() {
        format!("Slide {} of {}", e.index() + 1, e.count())
    } else {
        format!("Slide {} of {} · {place}", e.index() + 1, e.count())
    };
    let footer = row()
        .key("slides-footer")
        .w_full()
        .items_center()
        .pl(14.0)
        .pr(8.0)
        .py(5.0)
        .gap(10.0)
        .child(
            text(place)
                .font(t.caption)
                .color(t.text_muted)
                .truncate()
                .min_w(0.0)
                .grow(1.0),
        )
        .child(text(status).font(t.caption).color(if e.is_dirty() {
            t.accent
        } else {
            t.text_muted
        }))
        .child(save_buttons(office, k));
    // The keys keep the focus where it is when a message above comes or goes.
    let body = row()
        .key("slides-body")
        .grow(1.0)
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .items_stretch()
        .child(slide_list(s, e, k, t))
        .child(vertical_hairline(t))
        .child(work);
    pane.child(effects::beside(body, e, k, t))
        .child(hairline(t))
        .child(footer)
}

fn swatches(e: &DeckEditor, menu: Menu, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let part = e.part().unwrap_or_default();
    let swatch = |name: String| {
        let color = e.now.deck.color(part, &name)?;
        let label = name.clone();
        Some(
            el().size(18.0, 18.0)
                .radius(4.0)
                .fill(slide_color(color))
                .border(1.0, t.border_strong)
                .cursor(Cursor::Pointer)
                .focusable(true)
                .role("menuitem")
                .label(label.clone())
                .help(label)
                .on_press(run(move |e| e.paint(menu, &name))),
        )
    };
    let line = |names: Vec<String>| {
        row()
            .gap(4.0)
            .px(8.0)
            .py(2.0)
            .children(names.into_iter().filter_map(swatch))
    };
    let mut out: Vec<El> = SHADES
        .iter()
        .map(|shade| line(THEME_COLORS.iter().map(|c| format!("{c}{shade}")).collect()))
        .collect();
    out.push(el().h(4.0));
    out.push(line(FIXED_COLORS.map(String::from).to_vec()));
    if !matches!(menu, Menu::TextColor | Menu::Motion(_)) {
        let label = match menu {
            Menu::Line => "No outline",
            _ if e.selected.is_empty() => "Theme background",
            _ => "No fill",
        };
        out.push(
            MenuRow::new(label)
                .on_click_tx(run(move |e| e.paint(menu, "none")))
                .build(k, t),
        );
    }
    out
}

fn rows(e: &DeckEditor, menu: Menu, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    fn item<R>(label: impl Into<String>, work: impl Fn(&mut DeckEditor) -> R + 'static) -> MenuRow {
        MenuRow::new(label).on_click_tx(run(work))
    }
    let build = |row: MenuRow| row.build(k, t);
    let keyed = |row: MenuRow, keys: &str| build(row.trailing(Trailing::Shortcut(keys.into())));
    let clip = |cut: bool, label: &str| {
        let work = use_clipboard(move |s, tx| clipboard::copy(s, cut, tx));
        keyed(
            MenuRow::new(label).on_click_tx(work),
            if cut { "Cmd+X" } else { "Cmd+C" },
        )
    };
    let paste = |is_plain: bool| {
        let work = use_clipboard(move |_, tx| clipboard::paste(tx, is_plain));
        let (label, keys) = if is_plain {
            ("Paste as plain text", "Cmd+Shift+V")
        } else {
            ("Paste", "Cmd+V")
        };
        keyed(MenuRow::new(label).on_click_tx(work), keys)
    };
    let order = || {
        let mut out: Vec<El> = [
            ("Bring to front", "front", "Cmd+Shift+]"),
            ("Bring forward", "forward", "Cmd+]"),
            ("Send backward", "backward", "Cmd+["),
            ("Send to back", "back", "Cmd+Shift+["),
        ]
        .into_iter()
        .map(|(label, to, keys)| keyed(item(label, move |e| e.order(to)), keys))
        .collect();
        out.push(menu_separator(t));
        out.push(keyed(
            item("Group", DeckEditor::group).disabled(e.selected.len() < 2),
            "Cmd+G",
        ));
        out.push(keyed(
            item("Ungroup", DeckEditor::ungroup).disabled(!e.has_group()),
            "Cmd+Shift+G",
        ));
        out.push(menu_separator(t));
        out
    };
    let look = e.look();
    match menu {
        Menu::TextColor | Menu::Fill | Menu::Line | Menu::Motion(Choice::Color) => {
            swatches(e, menu, k, t)
        }
        Menu::Motion(choice) => effects::rows(e, choice, k, t),
        Menu::Layout => {
            let layouts = e.now.deck.layouts();
            let own = e.part().and_then(|part| e.now.deck.layout_of(part));
            let mut out = vec![build(item("New slide", {
                let own = own.clone();
                let layouts = layouts.clone();
                move |e| {
                    // After a title slide comes a content slide, otherwise more of the same.
                    let first = layouts.first().map(|(part, _)| part);
                    let same = own.as_ref().filter(|part| Some(*part) != first);
                    let name = same.and_then(|part| layouts.iter().find(|l| l.0 == *part));
                    e.add_slide(name.map(|(_, name)| name.clone()));
                }
            }))];
            if e.part().is_some() {
                out.push(build(item("Duplicate slide", DeckEditor::duplicate_slide)));
                out.push(menu_separator(t));
                out.push(
                    text("Layout of this slide")
                        .font(t.caption)
                        .color(t.text_muted)
                        .px(8.0)
                        .py(3.0),
                );
                for (part, name) in layouts {
                    let is_own = own.as_deref() == Some(part.as_str());
                    let label = name.clone();
                    out.push(build(
                        item(label, move |e| {
                            let op = json!({
                                "op": "set_layout", "slide": e.slide, "layout": name
                            });
                            if e.finish_editing() {
                                e.edit(Reach::Slide, vec![op]);
                            }
                        })
                        .selected(is_own),
                    ));
                }
            }
            out.push(menu_separator(t));
            let (width, height) = e.now.deck.size();
            for (label, size, ratio) in [
                ("Widescreen (16:9)", "16:9", 16.0 / 9.0),
                ("Standard (4:3)", "4:3", 4.0 / 3.0),
            ] {
                out.push(build(
                    item(label, move |e| {
                        let op = json!({ "op": "set_slide_size", "size": size });
                        if e.finish_editing() {
                            e.edit(Reach::Deck, vec![op]);
                        }
                    })
                    .selected((width / height - ratio).abs() < 0.01),
                ));
            }
            out
        }
        Menu::Insert => {
            let mut out = vec![
                build(item("Text box", DeckEditor::add_text_box)),
                build(MenuRow::new("Picture…").on_click_tx(choose_picture)),
                build(MenuRow::new("Video or sound…").on_click_tx(media::choose)),
                build(item("Table", DeckEditor::add_table)),
                build(item("Column chart", |e| e.add_chart("column"))),
                build(item("Line chart", |e| e.add_chart("line"))),
                build(item("Pie chart", |e| e.add_chart("pie"))),
                menu_separator(t),
                build(item("Line", |e| e.add_line(false))),
                build(item("Line with arrow", |e| e.add_line(true))),
            ];
            for (label, geometry) in SHAPES {
                out.push(build(item(label, move |e| e.add_shape(geometry))));
            }
            out
        }
        Menu::Font => {
            let mut out = vec![
                build(item("Theme heading font", |e| {
                    e.format(json!({ "font": "heading" }));
                })),
                build(item("Theme body font", |e| {
                    e.format(json!({ "font": "body" }));
                })),
                menu_separator(t),
            ];
            for font in FONTS {
                let is_own = look.is_some_and(|(l, _)| l.font == font);
                out.push(build(
                    item(font, move |e| e.format(json!({ "font": font }))).selected(is_own),
                ));
            }
            out
        }
        Menu::Size => SIZES
            .into_iter()
            .map(|size| {
                let is_own = look.is_some_and(|(l, _)| l.size == size as f32);
                build(
                    item(size.to_string(), move |e| e.format(json!({ "size": size })))
                        .selected(is_own),
                )
            })
            .collect(),
        Menu::Align => {
            let paragraph = look.and_then(|(_, p)| p);
            let own = paragraph.map(|p| p.align);
            let mut out = Vec::new();
            for (label, name, align, icon) in [
                ("Left", "left", TextAlign::Left, &ALIGN_LEFT),
                ("Center", "center", TextAlign::Center, &ALIGN_CENTER),
                ("Right", "right", TextAlign::Right, &ALIGN_RIGHT),
            ] {
                out.push(build(
                    item(label, move |e| e.format(json!({ "align": name })))
                        .icon(icon)
                        .selected(own == Some(align)),
                ));
            }
            let has_bullet = paragraph.is_some_and(|p| p.has_bullet);
            out.push(menu_separator(t));
            out.push(build(
                item("Bullets", move |e| {
                    e.format(json!({ "bullet": !has_bullet }));
                })
                .icon(&chat_icons::LIST)
                .selected(has_bullet),
            ));
            out.push(build(
                item("Numbers", |e| e.format(json!({ "bullet": "number" })))
                    .icon(&chat_icons::LIST_ORDERED),
            ));
            out
        }
        Menu::Arrange => {
            let mut out = order();
            for (label, to) in [
                ("Align left", "left"),
                ("Align center", "center"),
                ("Align right", "right"),
                ("Align top", "top"),
                ("Align middle", "middle"),
                ("Align bottom", "bottom"),
            ] {
                out.push(build(item(label, move |e| {
                    e.arrange(json!({ "op": "align_shapes", "to": to }));
                })));
            }
            for (label, direction) in [
                ("Distribute horizontally", "horizontal"),
                ("Distribute vertically", "vertical"),
            ] {
                let work = move |e: &mut DeckEditor| {
                    e.arrange(json!({ "op": "distribute_shapes", "direction": direction }));
                };
                // Between two shapes there is nothing to share out.
                out.push(build(item(label, work).disabled(e.selected.len() < 3)));
            }
            out.push(menu_separator(t));
            out.push(build(item("Turn right", DeckEditor::turn_right)));
            out.push(keyed(
                item("Duplicate", DeckEditor::duplicate_selected),
                "Cmd+D",
            ));
            out.push(build(
                item("Delete", DeckEditor::delete_selected).danger(true),
            ));
            out
        }
        Menu::Shape(..) if e.selected.is_empty() => vec![paste(false), paste(true)],
        Menu::Shape(..) => {
            let mut out = vec![
                clip(true, "Cut"),
                clip(false, "Copy"),
                paste(false),
                paste(true),
                keyed(item("Duplicate", DeckEditor::duplicate_selected), "Cmd+D"),
                menu_separator(t),
            ];
            out.extend(order());
            out.push(build(
                item("Delete", DeckEditor::delete_selected).danger(true),
            ));
            out
        }
        Menu::Slide(..) => {
            let chosen = e.chosen_slides().len();
            let is_all = chosen >= e.count();
            let named = |one: &str, many: &str| if chosen > 1 { many } else { one }.to_owned();
            let index = e.index();
            let is_hidden = e.is_hidden(index);
            let hide = if is_hidden {
                "Show in slide show"
            } else {
                "Hide in slide show"
            };
            vec![
                if is_all {
                    build(MenuRow::new("Cut").disabled(true))
                } else {
                    clip(true, "Cut")
                },
                clip(false, "Copy"),
                paste(false),
                paste(true),
                keyed(
                    item(
                        named("Duplicate slide", "Duplicate slides"),
                        DeckEditor::duplicate_slide,
                    ),
                    "Cmd+D",
                ),
                menu_separator(t),
                build(item(hide, move |e| e.hide_slide(!is_hidden))),
                build(item("Move up", |e| e.move_slide(-1)).disabled(index == 0 || chosen > 1)),
                build(
                    item("Move down", |e| e.move_slide(1))
                        .disabled(index + 1 >= e.count() || chosen > 1),
                ),
                menu_separator(t),
                build(
                    item(
                        named("Delete slide", "Delete slides"),
                        DeckEditor::delete_slide,
                    )
                    .danger(true)
                    .disabled(is_all),
                ),
            ]
        }
    }
}

/// The open menu, for the window's overlay layer.
pub(in super::super) fn menus(
    s: &AppState,
    e: &DeckEditor,
    k: &Kit,
    t: &ThemeTokens,
    layer: &mut Vec<El>,
) {
    let Some(menu) = e.menu else { return };
    let close = |s: &mut AppState| {
        with(s, |e| e.menu = None);
    };
    let rows = rows(e, menu, k, t);
    let motion = s.motion_tokens();
    if let Menu::Slide(x, y) | Menu::Shape(x, y) = menu {
        let key = if matches!(menu, Menu::Slide(..)) {
            "slides-slide-menu"
        } else {
            "slides-shape-menu"
        };
        push_context_menu_at(key, x, y, rows, close, motion, k, t, layer);
        return;
    }
    let before = layer.len();
    layer.push(
        if matches!(
            menu,
            Menu::TextColor | Menu::Fill | Menu::Line | Menu::Motion(Choice::Color)
        ) {
            // Rows of swatches are not a list to step through.
            menu_card(k, t, rows)
                .key("slides-menu")
                .anchored_fit(menu.anchor(), Side::Bottom, Align::Start, 4.0)
                .modal(true, close)
        } else {
            // A long list scrolls, since a window can be low.
            let rows = vec![
                col()
                    .key("slides-menu-rows")
                    .w_full()
                    .shrink()
                    .min_h(0.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .children(rows),
            ];
            anchored_menu(
                "slides-menu",
                menu.anchor(),
                Side::Bottom,
                Align::Start,
                4.0,
                rows,
                close,
                k,
                t,
            )
        },
    );
    motion.polish_pushed_popover_since(layer, before, false);
}
