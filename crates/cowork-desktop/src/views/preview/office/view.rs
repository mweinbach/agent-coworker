//! What the document and slide editors share: icons, the notice bar, and the wait for a file.
use rune::{El, Icon, Tx, col, row, text};
use rune_kit::{ControlSize, Kit, Spinner};

use super::{Leave, OfficeEditor, finish, older, request_leave, save, save_as, slides, word};
use crate::state::AppState;
use crate::theme::ThemeTokens;
use crate::views::base::{danger_button, ghost_button, primary_button, secondary_button};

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
    let mut actions = row().items_center().flex_wrap().gap(6.);
    if e.version.is_some() {
        // A copy keeps the edits when the original changed or is gone.
        actions = actions.child(
            primary_button("Save a copy")
                .control_size(ControlSize::Small)
                .disabled(e.busy())
                .on_press(|s: &mut AppState, tx: &mut Tx| save_as(s, tx))
                .build(k)
                .key("office-save-copy"),
        );
    }
    actions = actions.child(
        secondary_button(if e.version.is_none() {
            "Retry"
        } else {
            "Reload"
        })
        .control_size(ControlSize::Small)
        .on_press(|s: &mut AppState| request_leave(s, Leave::Reload))
        .build(k)
        .key("office-reload"),
    );
    banner
        .child(text(msg).font(t.ui_small).color(t.danger).wrap())
        .child(actions)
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
            primary_button(if e.busy() {
                "Saving…"
            } else if older::is_older(&e.path) {
                "Save as .docx"
            } else {
                "Save"
            })
            .control_size(ControlSize::Small)
            .disabled(!e.dirty() || e.busy())
            .on_press(|s: &mut AppState| save(s, None))
            .build(k)
            .key("office-save"),
        )
}

pub(crate) fn render(s: &AppState, e: &OfficeEditor, k: &Kit, t: &ThemeTokens) -> El {
    if let Some(deck) = e.deck.as_deref() {
        return slides::render(s, e, deck, k, t);
    }
    if let Some(word) = e.word.as_deref() {
        return word::editor(s, e, word, k, t);
    }
    let pane = col()
        .key("office-editor")
        .w_full()
        .h_full()
        .min_w(0.)
        .min_h(0.)
        .fill(t.panel_bg);
    if e.error.is_some() {
        pane.child(notice(e, k, t))
    } else {
        pane.center()
            .child(Spinner::new().size(18.).color(t.accent).build(k))
    }
}
