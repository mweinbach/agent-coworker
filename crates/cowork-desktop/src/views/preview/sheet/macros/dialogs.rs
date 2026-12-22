//! The dialog about macros. One dialog changes what it shows, so that nothing flashes between the
//! steps of a run.

use std::borrow::Cow;
use std::sync::Arc;

use cowork_office::sheets::vba::{Button, Message, MessageIcon, Question};
use rune::{El, ScrollSpec, TextEdit, Tx, col, icon, row, text};
use rune_kit::{ControlSize, Dialog, Kit, TextInput};

use super::engine::Asked;
use super::run::{Kind, Report, Run};
use super::{Macros, Shown, close, confirm, live, run, show, show_code};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{self, FilledInput, NavRow};
use crate::views::chat::icons as chat_icons;
use crate::views::preview::sheet::{SheetView, raw, view};
use crate::views::shell::overlays::{self, padded_dialog_body};

pub(super) const BACK: &str = "macro-back";
pub(super) const CANCEL: &str = "macro-cancel";
pub(super) const CLOSE: &str = "macro-close";
pub(super) const STOP: &str = "macro-stop";
pub(super) const ANSWER: &str = "macro-answer";
pub(super) const CODE: &str = "macro-code";

const WIDTH: f32 = 520.0;
const CODE_WIDTH: f32 = 900.0;
const CODE_HEIGHT: f32 = 460.0;
const LIST_HEIGHT: f32 = 300.0;
const OUTPUT_HEIGHT: f32 = 180.0;
const ROW_HEIGHT: f32 = 44.0;

pub(super) fn button_key(index: usize) -> String {
    format!("macro-button-{index}")
}

pub(super) fn line_key(line: usize) -> String {
    format!("macro-line-{line}")
}

fn no_stick() -> ScrollSpec {
    ScrollSpec {
        stick_bottom: false,
    }
}

/// Adds the dialog to the window's top layer while there is something to show.
pub(super) fn push_dialog(s: &AppState, k: &Kit, t: &ThemeTokens, layer: &mut Vec<El>) {
    let Some(v) = view(s) else { return };
    let Some(macros) = &v.macros else {
        return;
    };
    let mut width = WIDTH;
    let run = v.live.run.as_ref();
    let run = run.filter(|r| r.asked.is_some() || r.is_shown());
    let (title, about, body) = match (run, &v.shown_macros) {
        (Some(run), _) => match &run.asked {
            Some(Asked::Message(message, _)) => says(v, run, message, k, t),
            Some(Asked::Question(question, edit, _)) => asks(v, run, question, edit, k, t),
            None => working(s, v, run, k, t),
        },
        (None, None) => return,
        (None, Some(Shown::List)) => list(s, v, macros, k, t),
        (None, Some(Shown::Code { module, line })) => {
            width = CODE_WIDTH;
            code(s, v, macros, *module, *line, k, t)
        }
        (None, Some(Shown::Confirm(name))) => question(v, macros, name, k, t),
        (None, Some(Shown::TurnOn)) => turn_on(v, macros, k, t),
        (None, Some(Shown::Report(shown))) => report(s, v, macros, shown, k, t),
    };
    let dialog = Dialog::new("macros", title)
        .open(true)
        .width(width)
        .fit()
        .body_scrollable(true)
        .child(padded_dialog_body(about.as_deref(), body, t));
    // A running macro ends by itself, by an answer, or with Stop. Nothing else may hide it.
    let dialog = if run.is_some() {
        dialog.click_outside(false).close_disabled(true)
    } else {
        dialog.click_outside(true).on_close_tx(close)
    };
    s.motion_tokens().build_dialog(dialog, k, layer);
}

type Parts = (String, Option<String>, El);

fn body(parts: impl IntoIterator<Item = El>) -> El {
    col()
        .key("macro-dialog-body")
        .w_full()
        .gap(layout::SPACE_MD)
        .children(parts)
}

fn dialog_footer(actions: impl IntoIterator<Item = El>) -> El {
    overlays::dialog_footer(actions).key("macro-actions")
}

fn close_button(k: &Kit) -> El {
    base::secondary_button("Close")
        .on_press(close)
        .build(k)
        .default_button()
        .key(CLOSE)
}

/// A line with an icon in the color of what it is about.
fn note(words: impl Into<String>, tone: base::Tone, k: &Kit, t: &ThemeTokens) -> El {
    row()
        .w_full()
        .px(layout::FIELD_PX)
        .py(layout::SPACE_SM)
        .gap(layout::SPACE_SM)
        .items_start()
        .radius(layout::RADIUS_MD)
        .fill(tone.fill(k, t))
        .child(
            icon(&chat_icons::ALERT, layout::ICON_SM)
                .color(tone.ink(t))
                .a11y_hidden(),
        )
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .max_h(OUTPUT_HEIGHT)
                .scroll(no_stick())
                .child(
                    text(words.into())
                        .font(t.body)
                        .color(t.text_base)
                        .wrap_anywhere()
                        .selectable(true)
                        .w_full(),
                ),
        )
}

fn list(s: &AppState, v: &SheetView, macros: &Arc<Macros>, k: &Kit, t: &ThemeTokens) -> Parts {
    let mut parts = Vec::new();
    if let Some(error) = &macros.error {
        let words = format!("The macros in this file could not be read: {error}");
        parts.push(note(words, base::Tone::Danger, k, t).key("macro-trouble"));
    }
    let reason = v.cannot_run();
    if let Some(reason) = reason {
        parts.push(note(reason, base::Tone::Warning, k, t).key("macro-reason"));
    }
    if macros.list.is_empty() {
        if macros.error.is_none() {
            let words = "This file has code, but no macro that you can start.";
            parts.push(
                text(words)
                    .key("macro-none")
                    .font(t.body)
                    .color(t.text_base)
                    .wrap(),
            );
        }
    } else {
        let (macros, can_run) = (macros.clone(), reason.is_none());
        let (kit, tokens) = (k.clone(), *t);
        let growth = s.motion_tokens().growth_spec();
        let rows = col().w_full().growth(growth).virtual_rows(
            macros.list.len(),
            ROW_HEIGHT,
            |_: &AppState, i| Cow::Owned(format!("macro-row-{i}")),
            move |_: &AppState, i| macro_row(&macros, i, can_run, &kit, &tokens),
        );
        parts.push(
            col()
                .key("macro-list")
                .role("list")
                .label("Macros")
                .w_full()
                .max_h(LIST_HEIGHT)
                .scroll(no_stick())
                .child(rows),
        );
    }
    if !v.live.output.is_empty() {
        parts.push(output(s, v.live.output.len(), false, t));
    }
    let has_code = !macros.modules.is_empty();
    let events = (reason.is_none() && has_code).then(|| {
        let (label, is_on) = if v.live.is_on {
            ("Turn off macros", true)
        } else {
            ("Turn on macros", false)
        };
        base::secondary_button(label)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if is_on {
                    live::turn_off(s, tx);
                } else {
                    show(s, Shown::TurnOn, CANCEL, tx);
                }
            })
            .build(k)
            .key("macro-events")
    });
    // The modules of the workbook and its sheets come first, and most have no code.
    let first = macros.modules.iter().position(|m| m.lines.count() > 0);
    let first = first.unwrap_or(0);
    let all = base::secondary_button("View all code")
        .on_press(move |s: &mut AppState, tx: &mut Tx| show_code(s, first, None, tx))
        .build(k)
        .key("macro-all-code");
    parts.push(dialog_footer(
        (events.into_iter())
            .chain(has_code.then_some(all))
            .chain([close_button(k)]),
    ));
    let about = if v.live.is_on {
        "Macros are on. They also run when something happens in this workbook, until you close it."
    } else {
        "Macros are small programs in this file. They run only when you start one."
    };
    (
        format!("Macros in {}", v.name),
        Some(about.into()),
        body(parts),
    )
}

fn macro_row(macros: &Macros, index: usize, can_run: bool, k: &Kit, t: &ThemeTokens) -> El {
    let Some(entry) = macros.list.get(index) else {
        return row();
    };
    let small = |label: &str| base::secondary_button(label).control_size(ControlSize::Small);
    let (name, module) = (entry.full_name(), macros.module(&entry.module));
    let line = entry.line as usize;
    row()
        .role("listitem")
        .label(name.clone())
        .w_full()
        .h(ROW_HEIGHT)
        .gap(layout::SPACE_SM)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(
                    text(entry.name.clone())
                        .font(t.body)
                        .color(t.text_base)
                        .truncate(),
                )
                .child(
                    text(entry.module.clone())
                        .font(t.caption)
                        .color(t.text_muted)
                        .truncate(),
                ),
        )
        .child(
            small("View code")
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if let Some(module) = module {
                        show_code(s, module, Some(line), tx);
                    }
                })
                .build(k)
                .key(format!("macro-view-{index}")),
        )
        .child(
            small("Run")
                .disabled(!can_run)
                .on_press(move |s: &mut AppState, tx: &mut Tx| confirm(s, &name, tx))
                .build(k)
                .key(format!("macro-run-{index}")),
        )
}

fn code(
    s: &AppState,
    v: &SheetView,
    macros: &Macros,
    chosen: usize,
    line: Option<usize>,
    k: &Kit,
    t: &ThemeTokens,
) -> Parts {
    let mut modules = col()
        .key("macro-modules")
        .role("list")
        .label("Modules")
        .w(190.0)
        .h_full()
        .gap(1.0)
        .scroll(no_stick());
    for (index, module) in macros.modules.iter().enumerate() {
        modules = modules.child(
            NavRow::new(module.name.clone())
                .selected(index == chosen)
                .on_click_tx(move |s: &mut AppState, tx: &mut Tx| show_code(s, index, None, tx))
                .build(k, t)
                .key(format!("macro-module-{index}")),
        );
    }
    let Some(module) = macros.modules.get(chosen) else {
        return (String::new(), None, col());
    };
    let marked = line.map(|line| (line.saturating_sub(1), t.fill_soft));
    let lines = if module.lines.count() == 0 {
        text("This module has no code.")
            .font(t.body)
            .color(t.text_muted)
            .padding(layout::SPACE_MD)
    } else {
        raw::lines(s, &module.lines, marked, |i| line_key(i + 1), t)
    };
    let content = row()
        .key("macro-code-pane")
        .w_full()
        .h(CODE_HEIGHT)
        .gap(layout::SPACE_MD)
        .child(modules)
        .child(
            col()
                .key(CODE)
                .label(format!("Code of {}", module.name))
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .h_full()
                .radius(layout::RADIUS_MD)
                .border(1.0, t.border_muted)
                .scroll(no_stick())
                .child(lines),
        );
    let back = base::secondary_button("Back to the list")
        .on_press(|s: &mut AppState, tx: &mut Tx| show(s, Shown::List, CLOSE, tx))
        .build(k)
        .key(BACK);
    (
        format!("Code in {}", v.name),
        Some("This code can only be read here, not changed.".into()),
        body([content, dialog_footer([back, close_button(k)])]),
    )
}

/// Asks whether a macro may run.
fn question(v: &SheetView, macros: &Macros, name: &str, k: &Kit, t: &ThemeTokens) -> Parts {
    let place = cowork_office::sheets::vba::find_macro(&macros.list, name)
        .and_then(|m| Some((macros.module(&m.module)?, m.line as usize)));
    let mut buttons = Vec::new();
    if let Some((module, line)) = place {
        buttons.push(
            base::secondary_button("View code")
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    show_code(s, module, Some(line), tx);
                })
                .build(k)
                .key("macro-view"),
        );
    }
    buttons.push(
        base::secondary_button("Cancel")
            .on_press(close)
            .build(k)
            .default_button()
            .key(CANCEL),
    );
    let started = name.to_owned();
    buttons.push(
        base::primary_button("Run macro")
            .on_press(move |s: &mut AppState, tx: &mut Tx| run::start(s, started.clone(), tx))
            .build(k)
            .key("macro-start"),
    );
    let limits = text(
        "It can change anything in this workbook, and you can undo that. It cannot use other files, programs, or the internet.",
    );
    (
        format!("Run {name} in {}?", v.name),
        Some(
            "A macro is code that someone put in this file. Run it only if you trust them.".into(),
        ),
        body([
            limits
                .key("macro-limits")
                .font(t.body)
                .color(t.text_muted)
                .wrap()
                .w_full(),
            dialog_footer(buttons),
        ]),
    )
}

/// What the events of a workbook are for a person.
const EVENTS: [(&[&str], &str); 7] = [
    (&["open", "auto_open"], "when macros are turned on"),
    (&["change", "calculate"], "when cells change"),
    (&["selectionchange"], "when you choose cells"),
    (
        &["activate", "deactivate"],
        "when you go to another sheet or chart",
    ),
    (
        &["beforedoubleclick", "beforerightclick", "followhyperlink"],
        "when you click",
    ),
    (&["beforesave", "aftersave"], "when you save"),
    (
        &["beforeclose", "auto_close"],
        "when you close the workbook",
    ),
];

/// Asks whether all code of the workbook may run when something happens.
fn turn_on(v: &SheetView, macros: &Macros, k: &Kit, t: &ThemeTokens) -> Parts {
    let is_heard = |names: &[&str]| {
        let mut names = names.iter();
        names.any(|name| cowork_office::sheets::vba::is_heard(&macros.heard, name))
    };
    let found = EVENTS.iter().filter(|(names, _)| is_heard(names));
    let found: Vec<&str> = found.map(|(_, words)| *words).collect();
    let when = match &found[..] {
        [] => "Its code can then run by itself, such as at a time that it sets.".to_owned(),
        [only] => format!("Its code then runs by itself {only}."),
        [first @ .., last] => {
            format!(
                "Its code then runs by itself {}, and {last}.",
                first.join(", ")
            )
        }
    };
    let limits = "It can change anything in this workbook, and you can undo that. It cannot use other files, programs, or the internet. This ends when you close the workbook or turn macros off.";
    let lines = [when, limits.to_owned()].into_iter().enumerate();
    let lines = lines.map(|(at, words)| {
        text(words)
            .key(format!("macro-turn-on-{at}"))
            .font(t.body)
            .color(if at == 0 { t.text_base } else { t.text_muted })
            .wrap()
            .w_full()
    });
    let first = macros.modules.iter().position(|m| m.lines.count() > 0);
    let look = base::secondary_button("View code")
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            show_code(s, first.unwrap_or(0), None, tx);
        })
        .build(k)
        .key("macro-view");
    let cancel = base::secondary_button("Cancel")
        .on_press(close)
        .build(k)
        .default_button()
        .key(CANCEL);
    let yes = base::primary_button("Turn on macros")
        .on_press(live::turn_on)
        .build(k)
        .key("macro-turn-on");
    (
        format!("Turn on macros in {}?", v.name),
        Some(
            "Macros are code that someone put in this file. Turn them on only if you trust them."
                .into(),
        ),
        body(lines.chain([dialog_footer([look, cancel, yes])])),
    )
}

fn stop_button(run: &Run, k: &Kit) -> El {
    let label = if run.is_stopping {
        "Stopping…"
    } else {
        "Stop macro"
    };
    base::danger_button(label)
        .disabled(run.is_stopping)
        .on_press(run::stop)
        .build(k)
        .key(STOP)
        .help("Stops the code. What it did in the workbook is left out then.")
}

fn working(s: &AppState, v: &SheetView, run: &Run, k: &Kit, t: &ThemeTokens) -> Parts {
    let mut parts = Vec::new();
    if !run.output.is_empty() {
        parts.push(output(s, run.output.len(), true, t));
    }
    parts.push(dialog_footer([stop_button(run, k)]));
    (
        format!("Running {}", run.kind.words()),
        Some(format!(
            "{} stays as it is until the macro is done.",
            v.name
        )),
        body(parts),
    )
}

/// Says who shows a message. Its words come from the macro, which could pretend to be the app.
fn origin(v: &SheetView, run: &Run, t: &ThemeTokens) -> El {
    let who = match &run.kind {
        Kind::Macro(name) => format!("the macro {name}"),
        kind => kind.words(),
    };
    text(format!("Shown by {who} in {}", v.name))
        .key("macro-origin")
        .font(t.caption)
        .color(t.text_muted)
        .wrap()
        .w_full()
}

fn words(content: &str, t: &ThemeTokens) -> El {
    col()
        .key("macro-message")
        .w_full()
        .min_w(0.0)
        .max_h(LIST_HEIGHT)
        .scroll(no_stick())
        .child(
            text(content.to_owned())
                .key("macro-words")
                .font(t.body)
                .color(t.text_base)
                .wrap_anywhere()
                .selectable(true)
                .w_full(),
        )
}

fn says(v: &SheetView, run: &Run, message: &Message, k: &Kit, t: &ThemeTokens) -> Parts {
    let sign = match message.icon {
        MessageIcon::None => None,
        MessageIcon::Error => Some((&chat_icons::ALERT, base::Tone::Danger)),
        MessageIcon::Warning => Some((&chat_icons::ALERT, base::Tone::Warning)),
        MessageIcon::Question | MessageIcon::Information => {
            Some((&chat_icons::INFO, base::Tone::Info))
        }
    };
    let sign = sign.map(|(glyph, tone)| icon(glyph, 20.0).color(tone.ink(t)).a11y_hidden());
    let content = row()
        .key("macro-says")
        .w_full()
        .gap(layout::SPACE_MD)
        .items_start()
        .children(sign)
        .child(words(&message.text, t).grow(1.0).shrink());
    let buttons = message.buttons.iter().enumerate().map(|(index, &button)| {
        let is_default = index == message.default;
        let made = if is_default {
            base::primary_button(button.label())
        } else {
            base::secondary_button(button.label())
        };
        let made = made
            .on_press(move |s: &mut AppState, tx: &mut Tx| run::answer_message(s, button, tx))
            .build(k)
            .key(button_key(index));
        if is_default {
            made.default_button()
        } else {
            made
        }
    });
    let buttons = [stop_button(run, k)].into_iter().chain(buttons);
    let parts = body([origin(v, run, t), content, dialog_footer(buttons)]);
    // Escape means Cancel, or OK when that is the only answer.
    let escape = (message.buttons.iter().copied())
        .find(|b| *b == Button::Cancel)
        .or_else(|| (message.buttons.len() == 1).then(|| message.buttons[0]));
    let parts = parts.on_key_preview(move |s: &mut AppState, ev, tx| {
        let Some(button) = escape.filter(|_| ev.key == rune::Key::Escape) else {
            return false;
        };
        run::answer_message(s, button, tx);
        true
    });
    (message.title.clone(), None, parts)
}

fn asks(
    v: &SheetView,
    run: &Run,
    question: &Question,
    edit: &TextEdit,
    k: &Kit,
    t: &ThemeTokens,
) -> Parts {
    let input = TextInput::new(edit)
        .label("Answer")
        .on_edit(|s: &mut AppState| {
            let shown = s.preview_ui.sheet.as_deref_mut();
            match shown.and_then(|v| v.live.run.as_mut()?.asked.as_mut()) {
                Some(Asked::Question(_, edit, _)) => edit,
                _ => &mut s.preview_ui.retired_field,
            }
        })
        .on_submit(|s: &mut AppState, tx: &mut Tx| run::answer_question(s, false, tx));
    let field = col()
        .key(ANSWER)
        .w_full()
        .child(FilledInput::new(input, edit).build(k, t));
    let cancel = base::secondary_button("Cancel")
        .on_press(|s: &mut AppState, tx: &mut Tx| run::answer_question(s, true, tx))
        .build(k)
        .key("macro-no-answer");
    let ok = base::primary_button("OK")
        .on_press(|s: &mut AppState, tx: &mut Tx| run::answer_question(s, false, tx))
        .build(k)
        .key("macro-give-answer");
    let parts = body([
        origin(v, run, t),
        words(&question.text, t),
        field,
        dialog_footer([stop_button(run, k), cancel, ok]),
    ])
    .on_key_preview(|s: &mut AppState, ev, tx| {
        let is_escape = ev.key == rune::Key::Escape;
        if is_escape {
            run::answer_question(s, true, tx);
        }
        is_escape
    });
    (question.title.clone(), None, parts)
}

fn printed(s: &AppState) -> &[String] {
    let Some(v) = view(s) else { return &[] };
    match (&v.live.run, &v.shown_macros) {
        (Some(run), _) => &run.output,
        (None, Some(Shown::Report(report))) => &report.output,
        _ => &v.live.output,
    }
}

/// What the macro wrote with Debug.Print. While it runs, the end stays in view.
fn output(s: &AppState, count: usize, follows: bool, t: &ThemeTokens) -> El {
    let growth = s.motion_tokens().growth_spec();
    let (font, ink) = (t.code, t.text_base);
    let lines = col()
        .w_full()
        .padding(layout::SPACE_SM)
        .growth(growth)
        .virtual_rows(
            count,
            18.0,
            |_: &AppState, i| Cow::Owned(format!("macro-output-{i}")),
            move |s: &AppState, i| {
                let line = printed(s).get(i).cloned().unwrap_or_default();
                text(line)
                    .font(font)
                    .color(ink)
                    .wrap_anywhere()
                    .selectable(true)
                    .w_full()
            },
        );
    col()
        .key("macro-printed")
        .w_full()
        .gap(layout::SPACE_XS)
        .child(
            text("Output of Debug.Print")
                .font(t.caption)
                .color(t.text_muted),
        )
        .child(
            col()
                .key("macro-output")
                .role("log")
                .label("Output")
                .w_full()
                .max_h(OUTPUT_HEIGHT)
                .radius(layout::RADIUS_MD)
                .fill(t.fill_soft)
                .scroll(ScrollSpec {
                    stick_bottom: follows,
                })
                .child(lines),
        )
}

fn report(
    s: &AppState,
    v: &SheetView,
    macros: &Macros,
    shown: &Report,
    k: &Kit,
    t: &ThemeTokens,
) -> Parts {
    let mut parts = Vec::new();
    if let Some(trouble) = &shown.trouble {
        parts.push(note(trouble.clone(), base::Tone::Danger, k, t).key("macro-trouble"));
    }
    if !shown.notes.is_empty() {
        let notes = shown.notes.join("\n");
        parts.push(note(notes, base::Tone::Warning, k, t).key("macro-notes"));
    }
    if !shown.output.is_empty() {
        parts.push(output(s, shown.output.len(), false, t));
    }
    let off = (v.live.is_on && shown.trouble.is_some()).then(|| {
        base::secondary_button("Turn off macros")
            .on_press(live::turn_off)
            .build(k)
            .key("macro-turn-off")
    });
    let place = shown.place.as_ref();
    let place = place.and_then(|p| Some((macros.module(&p.module)?, p.line as usize)));
    let look = place.map(|(module, line)| {
        base::secondary_button("View code")
            .on_press(move |s: &mut AppState, tx: &mut Tx| show_code(s, module, Some(line), tx))
            .build(k)
            .key("macro-view")
    });
    parts.push(dialog_footer(
        off.into_iter().chain(look).chain([close_button(k)]),
    ));
    let about = (!shown.text.is_empty()).then(|| shown.text.clone());
    (shown.title.clone(), about, body(parts))
}
