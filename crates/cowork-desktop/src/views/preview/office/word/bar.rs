//! The toolbar of the Word editor, the small bar of a preview, and their menus.

use cowork_office::docs::edit::{Align as TextAlign, ListKind, TextFormat};
use cowork_office::docs::session::{Look, Session, TableEdit, Toggle};
use rune::{Align, El, FileDialogOptions, Icon, Side, Tx, el, row, text};
use rune_kit::{ControlSize, Kit, glyphs};

use super::super::background;
use super::pages::Zoom;
use super::{Menu, Slot, Word, choose, input, panels, settle};
use crate::state::AppState;
use crate::theme::{ThemeTokens, document_color};
use crate::views::base::trailing::Trailing;
use crate::views::base::{
    MenuRow, SelectTrigger, ToolbarButton, anchored_menu, ghost_button, icons as base_icons,
    menu_section_label, menu_separator, primary_button, push_context_menu_at, vertical_hairline,
};
use crate::views::chat::icons;
use crate::views::preview::office::view::{REDO, UNDERLINE, UNDO};
use crate::views::preview::office::{OfficeEditor, save, save_as};
use crate::views::preview::pdf::waker_for;

macro_rules! drawn {
    ($vis:vis $name:ident, $id:literal, $body:literal) => {
        $vis static $name: Icon = Icon {
            name: $id,
            view: 24.,
            body: concat!(
                r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#,
                $body,
                "</g>"
            ),
        };
    };
}

drawn!(
    STRIKE,
    "word-strike",
    r#"<path d="M16 5.5A5 4 0 0 0 12 4C9 4 7 5.6 7 7.7c0 1.5.8 2.6 2.4 3.3M4 12h16M7 17c.8 1.900 2.700 3 5 3 3 0 5-1.600 5-3.800 0-.6-.1-1-.3-1.500"/>"#
);
drawn!(
    COLOR,
    "word-color",
    r#"<path d="m6 16 6-13 6 13M8.300 11h7.400M4 21h16"/>"#
);
drawn!(
    HIGHLIGHT,
    "word-highlight",
    r#"<path d="m9 11-5 5v3h6l3-3M21 11l-4.500 4.500a2 2 0 0 1-2.800 0L9.500 11.300a2 2 0 0 1 0-2.800L14 4"/>"#
);
drawn!(LEFT, "word-left", r#"<path d="M4 6h16M4 12h10M4 18h13"/>"#);
drawn!(
    CENTER,
    "word-center",
    r#"<path d="M4 6h16M7 12h10M5.500 18h13"/>"#
);
drawn!(
    RIGHT,
    "word-right",
    r#"<path d="M4 6h16M10 12h10M7 18h13"/>"#
);
drawn!(
    JUSTIFY,
    "word-justify",
    r#"<path d="M4 6h16M4 12h16M4 18h16"/>"#
);
drawn!(PLUS, "word-plus", r#"<path d="M12 5v14M5 12h14"/>"#);
drawn!(
    TABLE,
    "word-table",
    r#"<path d="M4 5h16v14H4zM4 10h16M4 14.500h16M10 10v9M15 10v9"/>"#
);
drawn!(
    LINK,
    "word-link",
    r#"<path d="M10 14a4 4 0 0 0 5.700 0l3-3A4 4 0 0 0 13 5.300l-1 1M14 10a4 4 0 0 0-5.700 0l-3 3A4 4 0 0 0 11 18.700l1-1"/>"#
);
drawn!(pub(super) UP, "word-up", r#"<path d="m6 15 6-6 6 6"/>"#);
drawn!(pub(super) DOWN, "word-down", r#"<path d="m6 9 6 6 6-6"/>"#);
drawn!(
    BREAK,
    "word-break",
    r#"<path d="M6 3v5h12V3M6 21v-5h12v5M3 12h3M10 12h4M18 12h3"/>"#
);
drawn!(
    REVIEW,
    "word-review",
    r#"<path d="M4 6h10M4 11h6M4 16h5M13 19l1-3.500L20.500 9 23 11.500 16.500 18z"/>"#
);
drawn!(
    ZOOM,
    "word-zoom",
    r#"<path d="M11 4a7 7 0 1 0 0 14 7 7 0 0 0 0-14M16.500 16.500 21 21M8 11h6M11 8v6"/>"#
);

const COLORS: [(&str, u32); 16] = [
    ("Black", 0x00_00_00),
    ("Dark gray", 0x40_40_40),
    ("Gray", 0x7F_7F_7F),
    ("Light gray", 0xBF_BF_BF),
    ("Dark red", 0xC0_00_00),
    ("Red", 0xFF_00_00),
    ("Orange", 0xED_7D_31),
    ("Gold", 0xBF_90_00),
    ("Green", 0x37_86_4B),
    ("Teal", 0x00_80_80),
    ("Light blue", 0x2E_9B_D6),
    ("Blue", 0x1F_5F_BF),
    ("Navy", 0x1F_38_63),
    ("Purple", 0x70_30_A0),
    ("Pink", 0xC2_18_5B),
    ("Brown", 0x7B_4A_1E),
];
/// What Word calls its highlighter colors.
const HIGHLIGHTS: [(&str, &str, u32); 8] = [
    ("Yellow", "yellow", 0xFF_FF_00),
    ("Green", "green", 0x00_FF_00),
    ("Turquoise", "cyan", 0x00_FF_FF),
    ("Pink", "magenta", 0xFF_00_FF),
    ("Gray", "lightGray", 0xC0_C0_C0),
    ("Gold", "darkYellow", 0x80_80_00),
    ("Red", "red", 0xFF_00_00),
    ("Blue", "blue", 0x00_00_FF),
];
const FONTS: [&str; 10] = [
    "Aptos",
    "Arial",
    "Calibri",
    "Cambria",
    "Courier New",
    "Garamond",
    "Georgia",
    "Helvetica",
    "Times New Roman",
    "Verdana",
];
const SIZES: [u16; 14] = [8, 9, 10, 11, 12, 14, 16, 18, 20, 24, 28, 36, 48, 72];
const ALIGNS: [(&str, TextAlign, &Icon); 4] = [
    ("Align left", TextAlign::Left, &LEFT),
    ("Center", TextAlign::Center, &CENTER),
    ("Align right", TextAlign::Right, &RIGHT),
    ("Justify", TextAlign::Justify, &JUSTIFY),
];
const PICKER: [usize; 2] = [6, 8];

fn toggle_menu(s: &mut AppState, slot: Slot, menu: Menu) {
    if let Some(word) = slot.get_mut(s) {
        word.menu = (word.menu != Some(menu)).then_some(menu);
        word.table_size = [0, 0];
    }
}

fn menu_key(slot: Slot, menu: Menu) -> String {
    slot.key(match menu {
        Menu::Style => "style",
        Menu::Font => "font",
        Menu::Size => "size",
        Menu::Color => "color",
        Menu::Highlight => "highlight",
        Menu::Align => "align",
        Menu::Insert | Menu::NewTable => "insert",
        Menu::Table => "table",
        Menu::Review => "review",
        Menu::Zoom => "zoom",
        Menu::Context(_) => "context",
    })
}

fn opener(
    word: &Word,
    slot: Slot,
    menu: Menu,
    glyph: &'static Icon,
    label: &str,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    ToolbarButton::new(glyph, label)
        .help(label)
        .open(word.menu == Some(menu))
        .on_click(move |s| toggle_menu(s, slot, menu))
        .build(k, t)
        .key(menu_key(slot, menu))
}

fn picker(
    word: &Word,
    menu: Menu,
    value: String,
    label: &str,
    width: f32,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    SelectTrigger::new(Some(value))
        .label(label)
        .width(width)
        .open(word.menu == Some(menu))
        .on_click(move |s| toggle_menu(s, Slot::Editor, menu))
        .build(k, t)
        .key(menu_key(Slot::Editor, menu))
}

fn act(
    glyph: &'static Icon,
    label: &'static str,
    run: impl Fn(&mut Session) -> Result<(), String> + Copy + 'static,
) -> ToolbarButton {
    ToolbarButton::new(glyph, label)
        .help(label)
        .on_click_tx(move |s, tx| choose(s, tx, run))
}

/// Word names its own styles in lowercase, such as "heading 1", and shows them with a capital.
fn style_label(name: &str) -> String {
    let mut chars = name.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// A size as people write it: 11, 10.5.
fn points(size: f32) -> String {
    format!("{}", (size * 2.).round() / 2.)
}

pub(super) fn toolbar(word: &Word, k: &Kit, t: &ThemeTokens) -> El {
    let doc = &word.session;
    let look = doc.look();
    let slot = Slot::Editor;
    let sep = || vertical_hairline(t).h(16.).mx(4.);
    let mut bar = row()
        .key("office-toolbar")
        .w_full()
        .min_w(0.)
        .items_center()
        .flex_wrap()
        .gap(1.)
        .px(8.)
        .py(5.)
        .child(
            act(&UNDO, "Undo", |doc| doc.undo().map(drop))
                .shortcut("cmd+z")
                .disabled(!doc.can_undo())
                .build(k, t)
                .key("office-Undo"),
        )
        .child(
            act(&REDO, "Redo", |doc| doc.redo().map(drop))
                .shortcut("cmd+shift+z")
                .disabled(!doc.can_redo())
                .build(k, t)
                .key("office-Redo"),
        )
        .child(sep())
        .child(
            picker(
                word,
                Menu::Style,
                style_label(&look.style),
                "Paragraph style",
                116.,
                k,
                t,
            )
            .mr(4.),
        )
        .child(
            picker(
                word,
                Menu::Font,
                look.font.clone().unwrap_or_else(|| "Mixed".into()),
                "Font",
                112.,
                k,
                t,
            )
            .mr(4.),
        )
        .child(picker(
            word,
            Menu::Size,
            look.size.map_or_else(String::new, points),
            "Text size",
            70.,
            k,
            t,
        ))
        .child(sep());
    for (glyph, label, shortcut, on, what) in [
        (&icons::BOLD, "Bold", "cmd+b", look.bold, Toggle::Bold),
        (
            &icons::ITALIC,
            "Italic",
            "cmd+i",
            look.italic,
            Toggle::Italic,
        ),
        (
            &UNDERLINE,
            "Underline",
            "cmd+u",
            look.underline,
            Toggle::Underline,
        ),
        (
            &STRIKE,
            "Strikethrough",
            "cmd+shift+x",
            look.strike,
            Toggle::Strike,
        ),
    ] {
        bar = bar.child(
            act(glyph, label, move |doc| doc.toggle(what))
                .shortcut(shortcut)
                .toggled(on)
                .build(k, t)
                .key(format!("office-{label}")),
        );
    }
    bar = bar
        .child(opener(word, slot, Menu::Color, &COLOR, "Text color", k, t))
        .child(opener(
            word,
            slot,
            Menu::Highlight,
            &HIGHLIGHT,
            "Highlight",
            k,
            t,
        ))
        .child(sep());
    for (glyph, label, shortcut, kind) in [
        (
            &icons::LIST,
            "Bulleted list",
            "cmd+shift+8",
            ListKind::Bullet,
        ),
        (
            &icons::LIST_ORDERED,
            "Numbered list",
            "cmd+shift+7",
            ListKind::Number,
        ),
    ] {
        bar = bar.child(
            act(glyph, label, move |doc| doc.toggle_list(kind))
                .shortcut(shortcut)
                .toggled(look.list == Some(kind))
                .build(k, t)
                .key(format!("office-{label}")),
        );
    }
    let aligned = ALIGNS
        .iter()
        .find(|(_, a, _)| look.align == Some(*a))
        .map_or(&LEFT, |(_, _, glyph)| glyph);
    bar = bar
        .child(opener(word, slot, Menu::Align, aligned, "Alignment", k, t))
        .child(sep())
        .child(opener(word, slot, Menu::Insert, &PLUS, "Insert", k, t));
    if doc.table().is_some() {
        bar = bar.child(opener(word, slot, Menu::Table, &TABLE, "Table", k, t));
    }
    bar = bar
        .child(opener(word, slot, Menu::Review, &REVIEW, "Review", k, t))
        .child(
            ToolbarButton::new(&icons::MESSAGE_SQUARE, "Comments and changes")
                .help("Comments and changes")
                .toggled(word.comments_shown())
                .on_click_tx(|s, tx| {
                    if let Some(word) = Slot::Editor.get_mut(s) {
                        word.comments = Some(!word.comments_shown());
                    }
                    settle(s, Slot::Editor, false, tx);
                })
                .build(k, t)
                .key("office-comments-toggle"),
        )
        .child(find_button(word, slot, k, t))
        .child(opener(word, slot, Menu::Zoom, &ZOOM, "Zoom", k, t));
    bar
}

/// Save As and Save, at the end of the line that says whether there are changes.
pub(super) fn save_buttons(e: &OfficeEditor, k: &Kit) -> El {
    row()
        .items_center()
        .gap(2.)
        .child(
            ghost_button("Save As…")
                .control_size(ControlSize::Small)
                .disabled(e.busy())
                .on_press(save_as)
                .build(k)
                .key("office-save-as"),
        )
        .child(
            primary_button(if e.busy() { "Saving…" } else { "Save" })
                .control_size(ControlSize::Small)
                .disabled(!e.dirty() || e.busy())
                .on_press(|s: &mut AppState| save(s, None))
                .build(k)
                .key("office-save"),
        )
}

fn find_button(word: &Word, slot: Slot, k: &Kit, t: &ThemeTokens) -> El {
    ToolbarButton::new(&base_icons::SEARCH, "Find")
        .help(if word.editable {
            "Find and replace"
        } else {
            "Find"
        })
        .shortcut("cmd+f")
        .toggled(word.find.is_some())
        .on_click_tx(move |s, tx| {
            if slot.get_mut(s).is_some_and(|w| w.find.take().is_none()) {
                input::open_find(s, slot, tx);
            }
        })
        .build(k, t)
        .key(slot.key("find-toggle"))
}

/// What the bottom of the editor and the top of a preview say about the place in the document.
pub(super) fn place(word: &Word) -> String {
    let placed = word.session.placed();
    let page = if word.editable {
        word.session.caret().map_or(0, |c| c.page)
    } else {
        word.view.page_in_view()
    };
    format!("Page {} of {}", page + 1, placed.pages.len().max(1))
}

pub(super) fn preview_bar(word: &Word, slot: Slot, k: &Kit, t: &ThemeTokens) -> El {
    let notes = &word.session.placed().notes;
    let mut bar = row()
        .w_full()
        .items_center()
        .gap(2.)
        .pl(14.)
        .pr(8.)
        .py(3.)
        .child(
            text(place(word))
                .font(t.ui_small)
                .color(t.text_muted)
                .truncate()
                .grow(1.),
        );
    if !notes.is_empty() {
        bar = bar.child(
            ToolbarButton::new(&icons::INFO, "Drawn differently from Word")
                .muted(true)
                .help(notes.join("\n"))
                .build(k, t),
        );
    }
    bar.child(find_button(word, slot, k, t)).child(opener(
        word,
        slot,
        Menu::Zoom,
        &ZOOM,
        "Zoom",
        k,
        t,
    ))
}

fn pick(
    label: impl Into<String>,
    on: bool,
    run: impl Fn(&mut Session) -> Result<(), String> + 'static,
) -> MenuRow {
    MenuRow::new(label)
        .selected(on)
        .on_click_tx(move |s, tx| choose(s, tx, &run))
}

fn swatches(cells: Vec<El>) -> Vec<El> {
    let mut rows = Vec::new();
    let mut cells = cells.into_iter().peekable();
    while cells.peek().is_some() {
        rows.push(
            row()
                .px(6.)
                .py(3.)
                .gap(6.)
                .children(cells.by_ref().take(8).collect::<Vec<_>>()),
        );
    }
    rows
}

fn swatch(
    name: &'static str,
    color: u32,
    on: bool,
    k: &Kit,
    t: &ThemeTokens,
    run: impl Fn(&mut Session) -> Result<(), String> + 'static,
) -> El {
    k.interactive(
        el().key(format!("swatch-{name}"))
            .size(22., 22.)
            .radius(5.)
            .fill(document_color(color))
            .border(
                if on { 2. } else { 1. },
                if on { t.accent } else { t.border },
            )
            .focusable(true),
    )
    .role("menuitem")
    .label(name)
    .help(name)
    .on_press(move |s: &mut AppState, tx: &mut Tx| choose(s, tx, &run))
}

fn hex(color: Option<cowork_office::render::Color>) -> Option<u32> {
    color.map(|c| u32::from_be_bytes([0, c.r, c.g, c.b]))
}

fn color_rows(look: &Look, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let now = hex(look.color);
    let mut rows = vec![
        pick("Automatic", false, |doc| {
            doc.format_text(TextFormat {
                color: Some("none".into()),
                ..Default::default()
            })
        })
        .build(k, t),
    ];
    rows.extend(swatches(
        COLORS
            .iter()
            .map(|&(name, color)| {
                swatch(name, color, now == Some(color), k, t, move |doc| {
                    doc.format_text(TextFormat {
                        color: Some(format!("{color:06X}")),
                        ..Default::default()
                    })
                })
            })
            .collect(),
    ));
    rows
}

fn highlight_rows(look: &Look, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let now = hex(look.highlight);
    let mut rows = vec![
        pick("No highlight", look.highlight.is_none(), |doc| {
            doc.format_text(TextFormat {
                highlight: Some("none".into()),
                ..Default::default()
            })
        })
        .build(k, t),
    ];
    rows.extend(swatches(
        HIGHLIGHTS
            .iter()
            .map(|&(label, name, color)| {
                swatch(label, color, now == Some(color), k, t, move |doc| {
                    doc.format_text(TextFormat {
                        highlight: Some(name.into()),
                        ..Default::default()
                    })
                })
            })
            .collect(),
    ));
    rows
}

/// A grid to press on for a new table, as wide and tall as the pointer reaches.
fn table_picker(word: &Word, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let [rows, columns] = word.table_size;
    let label = if rows == 0 {
        "Choose a size".to_owned()
    } else {
        format!("{rows} rows, {columns} columns")
    };
    let mut out = vec![menu_section_label(k, t, label)];
    for r in 1..=PICKER[0] {
        out.push(
            row()
                .px(8.)
                .py(1.5)
                .gap(3.)
                .children((1..=PICKER[1]).map(|c| {
                    let on = r <= rows && c <= columns;
                    el().key(format!("table-{r}-{c}"))
                        .size(20., 18.)
                        .radius(3.)
                        .fill(if on { t.accent_soft } else { t.fill_soft })
                        .border(1., if on { t.accent } else { t.border_muted })
                        .role("menuitem")
                        .label(format!("{r} by {c} table"))
                        .on_hover(move |s: &mut AppState| {
                            if let Some(word) = Slot::Editor.get_mut(s) {
                                word.table_size = [r, c];
                            }
                        })
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            choose(s, tx, |doc| doc.insert_table(r, c));
                        })
                })),
        );
    }
    out
}

fn insert_rows(k: &Kit, t: &ThemeTokens) -> Vec<El> {
    vec![
        MenuRow::new("Table")
            .icon(&TABLE)
            .trailing(Trailing::Chevron)
            .on_click(|s| toggle_menu(s, Slot::Editor, Menu::NewTable))
            .build(k, t)
            .key("office-insert-table"),
        MenuRow::new("Picture…")
            .icon(&icons::IMAGE)
            .on_click_tx(choose_picture)
            .build(k, t),
        MenuRow::new("Link…")
            .icon(&LINK)
            .trailing(Trailing::Shortcut("cmd+k".into()))
            .on_click_tx(panels::open_link)
            .build(k, t),
        MenuRow::new("Comment")
            .icon(&icons::MESSAGE_SQUARE)
            .trailing(Trailing::Shortcut("cmd+alt+m".into()))
            .on_click_tx(|s, tx| panels::write_comment(s, None, tx))
            .build(k, t),
        menu_separator(t),
        pick("Page break", false, Session::insert_page_break)
            .icon(&BREAK)
            .trailing(Trailing::Shortcut("cmd+enter".into()))
            .build(k, t),
    ]
}

fn table_rows(k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let item = |label: &str, what: TableEdit| pick(label, false, move |doc| doc.edit_table(what));
    vec![
        item("Insert row above", TableEdit::RowAbove).build(k, t),
        item("Insert row below", TableEdit::RowBelow).build(k, t),
        item("Insert column left", TableEdit::ColumnLeft).build(k, t),
        item("Insert column right", TableEdit::ColumnRight).build(k, t),
        menu_separator(t),
        item("Delete row", TableEdit::DeleteRow).build(k, t),
        item("Delete column", TableEdit::DeleteColumn).build(k, t),
        item("Delete table", TableEdit::DeleteTable)
            .danger(true)
            .build(k, t),
    ]
}

fn review_rows(doc: &Session, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let (tracking, shown) = (doc.tracking(), doc.show_changes());
    vec![
        pick("Track changes", tracking, move |doc| {
            doc.set_tracking(!tracking)
        })
        .build(k, t),
        pick("Show changes", shown, move |doc| {
            doc.set_show_changes(!shown)
        })
        .build(k, t),
        menu_separator(t),
        pick("Accept all changes", false, |doc| {
            doc.settle_changes(true, Vec::new())
        })
        .build(k, t),
        pick("Reject all changes", false, |doc| {
            doc.settle_changes(false, Vec::new())
        })
        .build(k, t),
    ]
}

fn zoom_rows(word: &Word, slot: Slot, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    [Zoom::Width]
        .into_iter()
        .chain([50, 75, 100, 125, 150, 200].map(Zoom::Percent))
        .map(|zoom| {
            MenuRow::new(match zoom {
                Zoom::Width => "Fit width".to_owned(),
                Zoom::Percent(p) => format!("{p}%"),
            })
            .selected(word.view.zoom == zoom)
            .on_click_tx(move |s, tx| {
                if let Some(word) = slot.get_mut(s) {
                    word.menu = None;
                    word.view.zoom = zoom;
                }
                settle(s, slot, true, tx);
                tx.focus(slot.key("pages"), false);
            })
            .build(k, t)
        })
        .collect()
}

fn context_rows(word: &Word, slot: Slot, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let selected = word.session.has_selection();
    let close = |s: &mut AppState, slot: Slot| {
        if let Some(word) = slot.get_mut(s) {
            word.menu = None;
        }
    };
    let copy = MenuRow::new("Copy")
        .trailing(Trailing::Shortcut("cmd+c".into()))
        .disabled(!selected)
        .on_click_tx(move |s, tx| {
            close(s, slot);
            input::copy(s, slot, tx);
        })
        .build(k, t);
    let look = word.session.look();
    let mut rows = Vec::new();
    if word.editable {
        rows.push(
            MenuRow::new("Cut")
                .trailing(Trailing::Shortcut("cmd+x".into()))
                .disabled(!selected)
                .on_click_tx(move |s, tx| {
                    close(s, slot);
                    input::cut(s, tx);
                })
                .build(k, t),
        );
    }
    rows.push(copy);
    if word.editable {
        rows.push(
            MenuRow::new("Paste")
                .trailing(Trailing::Shortcut("cmd+v".into()))
                .on_click_tx(move |s, tx| {
                    close(s, slot);
                    input::paste(tx, true);
                })
                .build(k, t),
        );
        rows.push(
            MenuRow::new("Paste as plain text")
                .trailing(Trailing::Shortcut("cmd+shift+v".into()))
                .on_click_tx(move |s, tx| {
                    close(s, slot);
                    input::paste(tx, false);
                })
                .build(k, t),
        );
        rows.push(menu_separator(t));
        rows.push(
            MenuRow::new("Comment")
                .on_click_tx(|s, tx| panels::write_comment(s, None, tx))
                .build(k, t),
        );
        rows.push(
            MenuRow::new(if look.link.is_some() {
                "Edit link…"
            } else {
                "Link…"
            })
            .on_click_tx(panels::open_link)
            .build(k, t),
        );
    }
    if look.link.is_some() {
        rows.push(
            MenuRow::new("Open link")
                .on_click(move |s| {
                    close(s, slot);
                    input::open_link_here(s, slot);
                })
                .build(k, t),
        );
    }
    if word.editable && word.session.table().is_some() {
        rows.push(menu_separator(t));
        rows.extend(table_rows(k, t));
    }
    rows
}

fn choose_picture(s: &mut AppState, tx: &mut Tx) {
    if let Some(word) = Slot::Editor.get_mut(s) {
        word.menu = None;
    }
    let options = FileDialogOptions {
        title: "Choose a picture".into(),
        filters: vec![(
            "Pictures".into(),
            ["png", "jpg", "jpeg", "gif", "bmp"]
                .map(String::from)
                .into(),
        )],
        ..Default::default()
    };
    tx.open_file(options, |s: &mut AppState, result, _| {
        let (now, waker) = (s.scene_mode, waker_for(s));
        let Some(word) = Slot::Editor.get_mut(s) else {
            return;
        };
        match result {
            Ok(Some(path)) => {
                word.picture = Some(background(now, waker, move || {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    crate::native::file_preview_read::read_picked_picture(&path)
                        .map(|bytes| (name.into_owned(), bytes.into()))
                        .map_err(|e| format!("Could not read this picture. {e}"))
                }));
            }
            Ok(None) => {}
            Err(e) => word.problem = Some(format!("Could not choose a picture. {e}")),
        }
    });
}

/// The menu that is open, over everything else in the window.
pub(in crate::views) fn push_overlays(s: &AppState, k: &Kit, t: &ThemeTokens, layer: &mut Vec<El>) {
    let open = Slot::Editor
        .get(s)
        .map(|w| (Slot::Editor, w))
        .into_iter()
        .chain(
            s.preview_ui
                .word
                .iter()
                .map(|w| (Slot::Preview(w.preview), w)),
        );
    for (slot, word) in open {
        let Some(menu) = word.menu else {
            continue;
        };
        let close = move |s: &mut AppState| {
            if let Some(word) = slot.get_mut(s) {
                word.menu = None;
            }
        };
        let look = word.session.look();
        let rows = match menu {
            Menu::Style => word
                .session
                .styles()
                .into_iter()
                .map(|style| {
                    let name = style.name.clone();
                    pick(
                        style_label(&style.name),
                        style.name == look.style,
                        move |doc| doc.set_style(&name),
                    )
                    .build(k, t)
                    .key(format!("office-style-{}", style.name))
                })
                .collect(),
            Menu::Font => {
                let mut fonts: Vec<String> = FONTS.map(String::from).into();
                if let Some(font) = look.font.clone().filter(|f| !fonts.contains(f)) {
                    fonts.insert(0, font);
                }
                fonts
                    .into_iter()
                    .map(|font| {
                        pick(
                            font.clone(),
                            look.font.as_ref() == Some(&font),
                            move |doc| {
                                doc.format_text(TextFormat {
                                    font: Some(font.clone()),
                                    ..Default::default()
                                })
                            },
                        )
                        .build(k, t)
                    })
                    .collect()
            }
            Menu::Size => SIZES
                .iter()
                .map(|&size| {
                    let size = f32::from(size);
                    pick(points(size), look.size == Some(size), move |doc| {
                        doc.format_text(TextFormat {
                            size: Some(size),
                            ..Default::default()
                        })
                    })
                    .build(k, t)
                })
                .collect(),
            Menu::Color => color_rows(&look, k, t),
            Menu::Highlight => highlight_rows(&look, k, t),
            Menu::Align => ALIGNS
                .iter()
                .map(|&(label, align, glyph)| {
                    pick(label, look.align == Some(align), move |doc| {
                        doc.set_align(align)
                    })
                    .icon(glyph)
                    .build(k, t)
                })
                .chain([
                    menu_separator(t),
                    pick("Increase indent", false, |doc| doc.indent(true)).build(k, t),
                    pick("Decrease indent", false, |doc| doc.indent(false)).build(k, t),
                ])
                .collect(),
            Menu::Insert => insert_rows(k, t),
            Menu::NewTable => table_picker(word, k, t),
            Menu::Table => table_rows(k, t),
            Menu::Review => review_rows(&word.session, k, t),
            Menu::Zoom => zoom_rows(word, slot, k, t),
            Menu::Context([x, y]) => {
                push_context_menu_at(
                    slot.key("context"),
                    x,
                    y,
                    context_rows(word, slot, k, t),
                    close,
                    s.motion_tokens(),
                    k,
                    t,
                    layer,
                );
                continue;
            }
        };
        layer.push(anchored_menu(
            format!("{}-{menu:?}", slot.key("menu")),
            menu_key(slot, menu),
            Side::Bottom,
            Align::Start,
            4.,
            rows,
            close,
            k,
            t,
        ));
        s.motion_tokens().polish_pushed_popover(layer, false);
    }
}

pub(super) fn close_button(
    label: &str,
    k: &Kit,
    t: &ThemeTokens,
    run: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    ToolbarButton::new(&glyphs::CLOSE, label)
        .muted(true)
        .help(label)
        .on_click_tx(run)
        .build(k, t)
}
