//! Asks for the password of protected code. It is compared with what the file stores, and there is
//! no other way in.

use cowork_office::sheets::vba::Lock;
use rune::{TextEdit, Tx, text};
use rune_kit::{Kit, TextInput};

use super::dialogs::{Parts, body, close_button, dialog_footer};
use super::{Macros, Shown, dialogs, show, show_code};
use crate::state::AppState;
use crate::theme::ThemeTokens;
use crate::views::base::{self, FilledInput};
use crate::views::preview::sheet::{SheetView, view_mut};

const PASSWORD: &str = "macro-password";

/// The code that somebody wants to see.
pub(in crate::views::preview::sheet) struct Locked {
    module: String,
    line: Option<usize>,
    password: TextEdit,
    is_wrong: bool,
}

impl Locked {
    pub(super) fn new(module: &str, line: Option<usize>) -> Self {
        Self {
            module: module.to_owned(),
            line,
            password: TextEdit::default(),
            is_wrong: false,
        }
    }
}

pub(super) fn ask(s: &mut AppState, module: &str, line: Option<usize>, tx: &mut Tx) {
    let locked = Locked::new(module, line);
    let can_open = view_mut(s).is_some_and(|v| matches!(v.macros().lock, Lock::Password(_)));
    let focus = if can_open { PASSWORD } else { dialogs::CLOSE };
    show(s, Shown::Locked(Box::new(locked)), focus, tx);
}

fn open(s: &mut AppState, tx: &mut Tx) {
    let Some(v) = view_mut(s) else { return };
    let macros = v.macros();
    let Some(Shown::Locked(locked)) = &mut v.shown_macros else {
        return;
    };
    let password = locked.password.text.clone();
    if macros.lock.opens_with(Some(&password)) {
        let (module, line) = (locked.module.clone(), locked.line);
        v.macro_password = Some(password);
        show_code(s, &module, line, tx);
        return;
    }
    locked.is_wrong = true;
    locked.password.set_selection(0, password.len());
    tx.focus(PASSWORD, false);
}

fn field(s: &mut AppState) -> &mut TextEdit {
    let shown = s.preview_ui.sheet.as_deref_mut();
    match shown.and_then(|v| v.shown_macros.as_mut()) {
        Some(Shown::Locked(locked)) => &mut locked.password,
        _ => &mut s.preview_ui.retired_field,
    }
}

pub(super) fn dialog(
    v: &SheetView,
    macros: &Macros,
    locked: &Locked,
    k: &Kit,
    t: &ThemeTokens,
) -> Parts {
    let back = base::secondary_button("Back to the list")
        .on_press(|s: &mut AppState, tx: &mut Tx| show(s, Shown::List, dialogs::CLOSE, tx))
        .build(k)
        .key(dialogs::BACK);
    let title = format!("The code in {} is protected", v.name);
    if !matches!(macros.lock, Lock::Password(_)) {
        let about = macros.lock.refusal(None);
        let footer = dialog_footer([back, close_button(k)]);
        return (title, about, body([footer]));
    }
    let input = TextInput::new(&locked.password)
        .label("Password")
        .placeholder("Password")
        .secure()
        .invalid(locked.is_wrong)
        .on_edit(field)
        .on_change(|s: &mut AppState, _: &mut Tx| {
            if let Some(Shown::Locked(locked)) = view_mut(s).and_then(|v| v.shown_macros.as_mut()) {
                locked.is_wrong = false;
            }
        })
        .on_submit(open);
    let mut parts = vec![
        FilledInput::new(input, &locked.password)
            .build(k, t)
            .key(PASSWORD),
    ];
    if locked.is_wrong {
        parts.push(
            text("That is not the password. Capital letters count.")
                .key("macro-wrong-password")
                .role("alert")
                .font(t.ui_small)
                .color(base::Tone::Danger.ink(t))
                .wrap(),
        );
    }
    let ok = base::primary_button("Show the code")
        .disabled(locked.password.text.is_empty())
        .on_press(open)
        .build(k)
        .key("macro-unlock");
    parts.push(dialog_footer([back, ok]));
    let about = "Enter the password that was set for the macros. You can run them without it.";
    (title, Some(about.into()), body(parts))
}
