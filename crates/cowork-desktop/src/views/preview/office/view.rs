//! Native rich-text editing surfaces shared by the document and slide panes.
use std::borrow::Cow;

use rune::{
    El, Icon, Key, KeyEvent, Mark, ScrollSpec, SurfaceFit, TextEdit, TextStyle, Tx, col,
    edit::Block as Paragraph, el, row, text, text_input,
};
use rune_kit::{ControlSize, Kit, Spinner};

use super::{
    Block, Leave, OfficeEditor, finish, handle_key, request_leave, rich, save, save_as,
    select_block, slides,
};
use crate::state::{AppState, PreviewImage};
use crate::theme::ThemeTokens;
use crate::views::base::{
    ToolbarButton, danger_button, ghost_button, hairline, primary_button, secondary_button,
};
use crate::views::chat::icons;

pub(super) static UNDERLINE: Icon = Icon {
    name: "office-underline",
    view: 24.,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M6 3v7a6 6 0 0 0 12 0V3M4 21h16"/></g>"#,
};
pub(super) static UNDO: Icon = Icon {
    name: "office-undo",
    view: 24.,
    body: r#"<path d="m9 5-5 5 5 5M4 10h10a6 6 0 0 1 6 6v2" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub(super) static REDO: Icon = Icon {
    name: "office-redo",
    view: 24.,
    body: r#"<path d="m15 5 5 5-5 5m5-5H10a6 6 0 0 0-6 6v2" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub(super) struct Row {
    first: usize,
    len: usize,
    table: bool,
}

// One virtual row per paragraph or table row, with a real editable field in
// each cell. A table cell containing several paragraphs retains each field.
pub(super) fn rows(blocks: &[Block]) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    let mut last = None;
    for (i, b) in blocks.iter().enumerate() {
        let table_row = b
            .label
            .strip_prefix("Table ")
            .and_then(|v| v.rsplit_once(','))
            .map(|(key, _)| key);
        if table_row.is_some()
            && table_row == last
            && let Some(row) = rows.last_mut()
        {
            row.len += 1;
        } else {
            rows.push(Row {
                first: i,
                len: 1,
                table: table_row.is_some(),
            });
        }
        last = table_row;
    }
    rows
}

fn focus(s: &mut AppState, i: usize, tx: &mut Tx) {
    if let Some(e) = s.preview_ui.office.as_deref_mut()
        && i < e.blocks.len()
    {
        e.selected = i;
        e.field(i).focused = true;
        tx.focus(format!("office-field-{i}"), false);
    }
}

fn modify(s: &mut AppState, tx: &mut Tx, change: impl FnOnce(&mut TextEdit)) {
    let Some(e) = s.preview_ui.office.as_deref_mut() else {
        return;
    };
    let i = e.selected;
    if e.busy()
        || !e
            .blocks
            .get(i)
            .is_some_and(|b| e.order.get(e.page) == Some(&b.page))
    {
        return;
    }
    change(e.field(i));
    e.did_edit(i);
    focus(s, i, tx);
}

fn field_key(s: &mut AppState, i: usize, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(e) = s.preview_ui.office.as_deref_mut() else {
        return false;
    };
    if e.busy() || i >= e.blocks.len() || e.field(i).is_composing() {
        return false;
    }
    e.selected = i;
    if ev.is_command('s') || matches!(ev.key, Key::PageUp | Key::PageDown | Key::Escape) {
        return handle_key(s, ev, tx);
    }
    if !ev.mods.alt && !ev.mods.shift {
        for (key, mark) in [
            ('b', Mark::Bold),
            ('i', Mark::Italic),
            ('u', Mark::Underline),
        ] {
            if ev.is_command(key) {
                modify(s, tx, |edit| edit.toggle_mark(mark));
                return true;
            }
        }
    }
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return false;
    }
    let edit = e.field(i);
    let plain = edit.anchor == edit.focus && !ev.mods.shift;
    let back = match ev.key {
        Key::Tab => ev.mods.shift,
        Key::Left | Key::Up if plain && edit.focus == 0 => true,
        Key::Right | Key::Down if plain && edit.focus == edit.text.len() => false,
        _ => return false,
    };
    let list = e.page_blocks();
    let Some(pos) = list
        .binary_search(&i)
        .ok()
        .and_then(|p| p.checked_add_signed(if back { -1 } else { 1 }))
    else {
        return false;
    };
    let Some(&next) = list.get(pos) else {
        return false;
    };
    let edit = e.field(next);
    edit.set_caret(if back { edit.text.len() } else { 0 });
    select_block(s, next, tx);
    true
}

fn field(s: &AppState, e: &OfficeEditor, i: usize, table: bool, t: &ThemeTokens) -> El {
    let Some(b) = e.blocks.get(i) else {
        return el();
    };
    let tmp;
    let edit = if let Some(f) = e.fields.get(&i) {
        &f.edit
    } else {
        tmp = rich::input(b, e.slides);
        &tmp
    };
    let title = e.slides && b.label == "Title";
    let style = if title {
        t.title_sm
    } else if table {
        t.ui_small
    } else {
        TextStyle {
            line_height: 23.,
            ..t.body_lg
        }
    };
    let selected = e.selected == i;
    let mut line = col()
        .key(format!("office-line-{i}"))
        .w_full()
        .min_w(0.)
        .gap(3.);
    let images = s
        .active_file_preview
        .as_ref()
        .and_then(|p| p.image.as_ref());
    let mut has_picture = false;
    if let Some(PreviewImage::Word(images)) = images {
        for image in images.for_block(&b.id) {
            has_picture = true;
            let [w, h] = image.size().unwrap_or([480, 200]);
            line = line.child(
                el().w_full()
                    .max_h(360.)
                    .aspect_ratio(w as f32 / h.max(1) as f32)
                    .pixels_fit(image.pixels(), SurfaceFit::Fit)
                    .role("image")
                    .label("Embedded picture"),
            );
        }
    }
    if e.slides {
        line = line.child(
            text(if e.block_dirty(i) {
                format!("{} · Edited", b.label)
            } else {
                b.label.clone()
            })
            .font(t.caption)
            .color(if selected { t.accent } else { t.text_muted })
            .truncate(),
        );
    }
    let mut edit_view = text_input(edit, style)
        .key(format!("office-field-{i}"))
        .label(b.label.clone())
        .color(t.text_base)
        .caret(t.accent, t.selection_bg)
        .w_full()
        .min_w(0.)
        .min_h(style.line_height)
        .read_only(e.busy())
        .on_edit(move |s: &mut AppState| {
            if let Some(editor) = s.preview_ui.office.as_deref_mut()
                && i < editor.blocks.len()
            {
                editor.field(i)
            } else {
                &mut s.preview_ui.retired_field
            }
        })
        .on_focus_change(move |s: &mut AppState, active, _| {
            if active
                && let Some(editor) = s.preview_ui.office.as_deref_mut()
                && i < editor.blocks.len()
            {
                editor.selected = i;
                editor.field(i);
            }
        })
        .on_input_change(move |s: &mut AppState, _| {
            if let Some(editor) = s.preview_ui.office.as_deref_mut()
                && i < editor.blocks.len()
            {
                editor.did_edit(i);
            }
        })
        .on_submit(move |s: &mut AppState, tx| {
            if let Some(editor) = s.preview_ui.office.as_deref_mut() {
                editor.selected = i;
            }
            modify(s, tx, |edit| edit.insert("\n"));
        })
        .on_input_key(move |s: &mut AppState, ev, tx| field_key(s, i, ev, tx));
    if e.slides || (e.blocks.len() == 1 && !has_picture) {
        edit_view = edit_view.placeholder(
            if e.slides {
                "Add text…"
            } else {
                "Start writing…"
            },
            t.text_faint,
        );
    }
    if e.slides {
        edit_view = edit_view.padding(9.).radius(7.).fill(t.input_bg).border(
            1.,
            if selected && edit.focused {
                t.focus_ring
            } else {
                t.border_muted
            },
        );
    }
    line.child(edit_view)
}

fn word_row(s: &AppState, e: &OfficeEditor, idx: usize, t: &ThemeTokens) -> El {
    let Some(r) = e.rows.get(idx) else {
        return el();
    };
    let key = format!("office-row-{idx}");
    if !r.table {
        return col()
            .key(key)
            .w_full()
            .py(4.)
            .child(field(s, e, r.first, false, t));
    }
    let mut cells = row().key(key).w_full().min_w(0.).items_stretch();
    let mut i = r.first;
    while i < r.first + r.len {
        let mut cell = col()
            .grow(1.)
            .shrink()
            .w(0.)
            .min_w(0.)
            .padding(7.)
            .gap(3.)
            .border(0.5, t.border);
        let label = &e.blocks[i].label;
        while i < r.first + r.len && &e.blocks[i].label == label {
            cell = cell.child(field(s, e, i, true, t));
            i += 1;
        }
        cells = cells.child(cell);
    }
    if r.len > 4 {
        cells = cells.min_w(128. * r.len as f32);
        return row().w_full().min_w(0.).scroll_x().child(cells);
    }
    cells
}

fn body(s: &AppState, e: &OfficeEditor, t: &ThemeTokens) -> El {
    let mut scroll = col()
        .key("office-body")
        .grow(1.)
        .shrink()
        .min_h(0.)
        .w_full()
        .min_w(0.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(8.)
        .items_center();
    let count = if e.slides {
        e.page_blocks().len()
    } else {
        e.rows.len()
    };
    if count == 0 {
        return scroll.child(
            text(if e.slides {
                "This slide has no editable text."
            } else {
                "This document has no editable text."
            })
            .font(t.body)
            .color(t.text_muted)
            .padding(20.)
            .wrap(),
        );
    }
    let mut page = col()
        .key("office-page")
        .w_full()
        .min_w(0.)
        .max_w(800.)
        .px(if e.slides { 16. } else { 26. })
        .py(18.);
    if e.slides {
        page = page.gap(12.);
    } else {
        scroll = scroll.fill(t.sidebar_bg).padding(10.);
        page = page
            .fill(t.panel_bg)
            .radius(5.)
            .border(1., t.border_muted)
            .min_h(560.);
    }
    if count > 60 {
        let is_slides = e.slides;
        let page_index = e.page;
        let tokens = *t;
        page = page.growth(s.motion_tokens().growth_spec()).virtual_rows(
            count,
            if is_slides { 84. } else { 40. },
            move |_: &AppState, i| Cow::Owned(format!("office-row-{page_index}-{i}")),
            move |s: &AppState, i| {
                let Some(e) = s.preview_ui.office.as_deref() else {
                    return el();
                };
                if is_slides {
                    e.page_blocks()
                        .get(i)
                        .map_or_else(el, |&idx| field(s, e, idx, false, &tokens))
                } else {
                    word_row(s, e, i, &tokens)
                }
            },
        );
    } else if e.slides {
        for &i in e.page_blocks() {
            page = page.child(field(s, e, i, false, t));
        }
    } else {
        for i in 0..count {
            page = page.child(word_row(s, e, i, t));
        }
    }
    scroll.child(page)
}

fn toolbar(e: &OfficeEditor, k: &Kit, t: &ThemeTokens) -> El {
    let edit = e.fields.get(&e.selected).map(|f| &f.edit);
    let off = e.busy() || edit.is_none() || e.page_blocks().is_empty();
    let mut bar = row()
        .key("office-toolbar")
        .w_full()
        .min_w(0.)
        .items_center()
        .flex_wrap()
        .gap(2.)
        .px(8.)
        .py(5.);
    let sep = || el().w(1.).h(16.).mx(3.).fill(t.border_muted);
    if !e.slides {
        for (label, kind) in [
            ("Body", Paragraph::Paragraph),
            ("Title", Paragraph::Heading(1)),
            ("H1", Paragraph::Heading(2)),
            ("H2", Paragraph::Heading(3)),
        ] {
            let active = edit.is_some_and(|f| f.current_block() == kind);
            bar = bar.child(
                ghost_button(label)
                    .control_size(ControlSize::Small)
                    .expanded(active)
                    .help(format!("Paragraph style · {}", rich::style_name(kind)))
                    .disabled(off)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        modify(s, tx, |field| {
                            let (a, f) = (field.anchor, field.focus);
                            field.set_selection(0, field.text.len());
                            field.set_block(kind);
                            field.set_selection(a, f);
                        })
                    })
                    .build(k)
                    .key(format!("office-style-{label}")),
            );
        }
        bar = bar.child(sep());
    }
    for (glyph, label, shortcut, mark) in [
        (&icons::BOLD, "Bold", "cmd+b", Mark::Bold),
        (&icons::ITALIC, "Italic", "cmd+i", Mark::Italic),
        (&UNDERLINE, "Underline", "cmd+u", Mark::Underline),
    ] {
        bar = bar.child(
            ToolbarButton::new(glyph, label)
                .shortcut(shortcut)
                .disabled(off)
                .toggled(edit.is_some_and(|f| f.has_mark(&mark)))
                .on_click_tx(move |s, tx| modify(s, tx, |edit| edit.toggle_mark(mark.clone())))
                .build(k, t)
                .key(format!("office-{label}")),
        );
    }
    bar = bar.child(sep());
    for (glyph, label, redo) in [(&UNDO, "Undo", false), (&REDO, "Redo", true)] {
        bar = bar.child(
            ToolbarButton::new(glyph, label)
                .disabled(
                    off || !edit.is_some_and(|f| {
                        let (undo_count, redo_count) = f.history_len();
                        if redo { redo_count > 0 } else { undo_count > 0 }
                    }),
                )
                .on_click_tx(move |s, tx| {
                    modify(s, tx, |edit| if redo { edit.redo() } else { edit.undo() })
                })
                .build(k, t)
                .key(format!("office-{label}")),
        );
    }
    bar.child(el().grow(1.))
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

pub(super) fn notice(e: &OfficeEditor, k: &Kit, t: &ThemeTokens) -> El {
    let mut banner = col()
        .key("office-notice")
        .w_full()
        .min_w(0.)
        .padding(10.)
        .gap(7.)
        .fill(t.fill_soft);
    if let Some(action) = &e.leave {
        let reload = matches!(action, Leave::Reload);
        let label = if reload {
            "Discard edits and reload from disk?"
        } else {
            "Save your changes before leaving?"
        };
        banner = banner.child(text(label).font(t.label).color(t.text_base).wrap());
        let mut actions = row().w_full().items_center().flex_wrap().gap(6.);
        actions = actions
            .child(
                secondary_button("Keep editing")
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut AppState| {
                        if let Some(e) = s.preview_ui.office.as_deref_mut() {
                            e.leave = None;
                        }
                    })
                    .build(k)
                    .key("office-stay"),
            )
            .child(
                danger_button(if reload {
                    "Discard and reload"
                } else {
                    "Discard"
                })
                .control_size(ControlSize::Small)
                .disabled(e.busy())
                .on_press(|s: &mut AppState| {
                    if let Some(exit) = s
                        .preview_ui
                        .office
                        .as_deref_mut()
                        .and_then(|e| e.leave.take())
                    {
                        finish(s, exit);
                    }
                })
                .build(k)
                .key("office-discard"),
            );
        if !reload {
            actions = actions.child(
                primary_button("Save changes")
                    .control_size(ControlSize::Small)
                    .disabled(e.busy())
                    .on_press(|s: &mut AppState| save(s, None))
                    .build(k)
                    .key("office-save-leave"),
            );
        }
        return banner.child(actions);
    }
    let msg = e
        .error
        .as_deref()
        .unwrap_or("The document changed on disk.");
    banner
        .child(text(msg).font(t.ui_small).color(t.danger).wrap())
        .child(
            row().items_center().gap(6.).child(
                secondary_button(if e.version.is_none() {
                    "Retry"
                } else {
                    "Reload"
                })
                .control_size(ControlSize::Small)
                .on_press(|s: &mut AppState| request_leave(s, Leave::Reload))
                .build(k)
                .key("office-reload"),
            ),
        )
}

pub(crate) fn render(s: &AppState, e: &OfficeEditor, k: &Kit, t: &ThemeTokens) -> El {
    let mut pane = col()
        .key("office-editor")
        .w_full()
        .h_full()
        .min_w(0.)
        .min_h(0.)
        .fill(t.panel_bg);
    if let Some(deck) = e.deck.as_deref() {
        return slides::render(s, e, deck, k, t);
    }
    if e.version.is_none() {
        return if e.error.is_some() {
            pane.child(notice(e, k, t))
        } else {
            pane.center()
                .child(Spinner::new().size(18.).color(t.accent).build(k))
        };
    }
    pane = pane.child(toolbar(e, k, t)).child(hairline(t));
    if e.leave.is_some() || e.error.is_some() {
        pane = pane.child(notice(e, k, t));
    }
    let status = if e.busy() {
        "Saving…"
    } else if e.dirty() {
        "Unsaved changes"
    } else if e.saved {
        "Saved"
    } else {
        ""
    };
    let label = e
        .blocks
        .get(e.selected)
        .filter(|b| Some(&b.page) == e.order.get(e.page))
        .map_or("", |b| b.label.as_str());
    let footer = row()
        .w_full()
        .items_center()
        .px(14.)
        .py(6.)
        .gap(10.)
        .child(
            text(label)
                .font(t.caption)
                .color(t.text_muted)
                .truncate()
                .min_w(0.)
                .grow(1.),
        )
        .child(
            text(status)
                .font(t.caption)
                .color(if e.dirty() { t.accent } else { t.text_muted }),
        );
    pane.child(body(s, e, t)).child(hairline(t)).child(footer)
}
