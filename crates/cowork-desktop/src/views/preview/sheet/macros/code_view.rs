//! What the editor for the code of the macros looks like.

use cowork_office::sheets::vba::ModuleKind;
use rune::{El, Key, TextEdit, TextHighlight, TextStyle, Tx, col, el, row, text};
use rune_kit::{CodeEditor, ControlSize, GutterLineFill, Kit, ScrollBar, TextInput, glyphs};

use super::Macros;
use super::code::{self, Ask, Coder, Naming, Then};
use super::dialogs::{BACK, CLOSE, CODE, Parts, body, dialog_footer, no_stick, note};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{
    self, FilledField, FilledInput, NavRow, ToolbarButton, Trailing, icons as base_icons,
};
use crate::views::chat::icons as chat_icons;
use crate::views::preview::sheet::SheetView;

const HEIGHT: f32 = 460.0;
const HEAD_HEIGHT: f32 = 32.0;
const FIND_HEIGHT: f32 = 40.0;
const MODULES_WIDTH: f32 = 210.0;
const LINE_HEIGHT: f32 = 20.0;
/// Short code fills the room it has, so that a click below it puts the caret at its end.
const ROWS: usize = 18;
/// Longer code has no colors, since they take time with each key.
const MAX_COLORED: usize = 256 * 1024;

const GROUPS: [(ModuleKind, &str); 4] = [
    (ModuleKind::Standard, "Modules"),
    (ModuleKind::Class, "Classes"),
    (ModuleKind::Document, "Workbook and sheets"),
    (ModuleKind::Form, "Forms"),
];

fn small(label: &str) -> rune_kit::Button {
    base::secondary_button(label).control_size(ControlSize::Small)
}

/// The name of a module, with the name that its sheet has in the workbook.
fn label(v: &SheetView, name: &str) -> String {
    let sheets = &v.book.sheets;
    let sheet = sheets.iter().find(|s| {
        let code_name = s.code_name.as_deref();
        code_name.is_some_and(|n| n.eq_ignore_ascii_case(name))
    });
    match sheet {
        Some(sheet) if !sheet.name.eq_ignore_ascii_case(name) => format!("{name} ({})", sheet.name),
        _ => name.to_owned(),
    }
}

fn modules(v: &SheetView, macros: &Macros, coder: &Coder, k: &Kit, t: &ThemeTokens) -> El {
    let mut list = col()
        .key("macro-modules")
        .role("list")
        .label("Modules")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .gap(1.0)
        .scroll(no_stick());
    for (kind, title) in GROUPS {
        let mut group = macros.modules.iter().filter(|m| m.kind == kind).peekable();
        if group.peek().is_none() {
            continue;
        }
        list = list.child(
            text(title)
                .key(format!("macro-group-{title}"))
                .font(t.caption)
                .color(t.text_muted)
                .padding(layout::SPACE_XS),
        );
        for module in group {
            let name = module.name.clone();
            let mut entry = NavRow::new(label(v, &name)).selected(name == coder.module);
            if coder.is_changed(macros, &name) {
                entry = entry
                    .trailing(Trailing::Dot(t.accent))
                    .help("Has changes that are not saved");
            }
            let key = format!("macro-module-{name}");
            let open = move |s: &mut AppState, tx: &mut Tx| code::open_module(s, &name, tx);
            list = list.child(entry.on_click_tx(open).build(k, t).key(key));
        }
    }
    let add = |label: &str, what, key: &str| {
        small(label)
            .on_press(move |s: &mut AppState, tx: &mut Tx| code::ask_name(s, what, tx))
            .build(k)
            .key(key)
    };
    let more = v.can_change_code().then(|| {
        row()
            .w_full()
            .gap(layout::SPACE_XS)
            .child(add("New module", Naming::Module, "macro-new-module"))
            .child(add("New class", Naming::Class, "macro-new-class"))
    });
    col()
        .w(MODULES_WIDTH)
        .h_full()
        .gap(layout::SPACE_SM)
        .child(list)
        .children(more)
}

/// The name of the module, and what can be done with it.
fn head(v: &SheetView, macros: &Macros, coder: &Coder, k: &Kit, t: &ThemeTokens) -> El {
    let kind = macros.module(&coder.module).map(|m| m.kind);
    let has_free_name = matches!(kind, Some(ModuleKind::Standard | ModuleKind::Class));
    let mut head = row()
        .w_full()
        .h(HEAD_HEIGHT)
        .shrink()
        .center_y()
        .gap(layout::SPACE_XS)
        .child(
            text(label(v, &coder.module))
                .key("macro-module-name")
                .font(t.body)
                .color(t.text_base)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        );
    if has_free_name && v.can_change_code() {
        let rename = |s: &mut AppState, tx: &mut Tx| code::ask_name(s, Naming::Rename, tx);
        head = head
            .child(
                small("Rename")
                    .on_press(rename)
                    .build(k)
                    .key("macro-rename"),
            )
            .child(
                small("Delete")
                    .on_press(code::ask_delete)
                    .build(k)
                    .key("macro-delete"),
            );
    }
    head.child(
        ToolbarButton::new(&base_icons::SEARCH, "Find")
            .shortcut("cmd+f")
            .on_click_tx(code::open_find)
            .build(k, t)
            .key("macro-find-open"),
    )
}

fn query(s: &mut AppState) -> &mut TextEdit {
    let shown = s.preview_ui.sheet.as_deref_mut();
    let coder = shown.and_then(|v| code::coder_of(&mut v.shown_macros));
    match coder.and_then(|c| c.find.as_mut()) {
        Some(find) => &mut find.query,
        None => &mut s.preview_ui.retired_field,
    }
}

fn find_bar(coder: &Coder, k: &Kit, t: &ThemeTokens) -> Option<El> {
    let find = coder.find.as_ref()?;
    let count = find.found.len();
    let words = match coder.chosen_match() {
        _ if find.query.text.is_empty() => String::new(),
        _ if count == 0 => "No matches".to_owned(),
        Some(index) => format!("{} of {count}", index + 1),
        None if count == 1 => "1 match".to_owned(),
        None => format!("{count} matches"),
    };
    let input = TextInput::new(&find.query)
        .label("Find")
        .placeholder("Find in this module")
        .leading_icon(&base_icons::SEARCH)
        .on_edit(query)
        .on_change(code::typed_query)
        .on_submit(|s: &mut AppState, tx: &mut Tx| code::step(s, true, tx));
    let arrow = |icon, label, is_forward| {
        ToolbarButton::new(icon, label)
            .disabled(count == 0)
            .on_click_tx(move |s: &mut AppState, tx: &mut Tx| code::step(s, is_forward, tx))
            .build(k, t)
    };
    let bar = row()
        .key("macro-find-bar")
        .w_full()
        .h(FIND_HEIGHT)
        .shrink()
        .center_y()
        .gap(layout::SPACE_XS)
        .on_escape(code::close_find)
        .child(
            FilledInput::new(input, &find.query)
                .width(220.0)
                .build(k, t)
                .key(code::FIND),
        )
        .child(arrow(&chat_icons::ARROW_UP, "Previous match", false).key("macro-find-previous"))
        .child(arrow(&chat_icons::ARROW_DOWN, "Next match", true).key("macro-find-next"))
        .child(
            text(words)
                .key("macro-find-count")
                .role("status")
                .font(t.ui_small)
                .color(t.text_muted)
                .shrink()
                .truncate(),
        )
        .child(el().grow(1.0))
        .child(
            ToolbarButton::new(&glyphs::CLOSE, "Close search")
                .muted(true)
                .on_click_tx(code::close_find)
                .build(k, t)
                .key("macro-find-close"),
        );
    Some(bar)
}

fn editor(v: &SheetView, coder: &Coder, k: &Kit, t: &ThemeTokens) -> El {
    let Some(edit) = coder.text() else {
        return el().w_full().h_full();
    };
    let is_long = edit.text.len() > MAX_COLORED;
    let style = TextStyle {
        line_height: LINE_HEIGHT,
        ..t.code
    };
    let mut input = CodeEditor::new(edit)
        .cache_key(&coder.module)
        .label(format!("Code of {}", coder.module))
        .plain()
        .style(style)
        .language_opt((!is_long).then(|| "vba".to_owned()))
        .rows(ROWS)
        .read_only(!v.can_change_code() || coder.asks.is_some())
        .reveal_caret_on_focus(true)
        .caret_color(t.accent)
        .selection_color(t.selection_bg)
        .on_edit_opt(code::text_field)
        .on_change(|s: &mut AppState, _: &mut Tx| code::typed(s));
    if let Some(find) = &coder.find {
        let chosen = coder.chosen_match();
        let faint = k.alpha(t.accent, 0.18);
        input = input.text_highlights(find.found.iter().enumerate().map(|(index, found)| {
            if Some(index) == chosen {
                TextHighlight::new(found.clone(), k.alpha(t.accent, 0.42)).key(code::MATCH)
            } else {
                TextHighlight::new(found.clone(), faint)
            }
        }));
    }
    if let Some(problem) = &coder.problem {
        let ink = base::Tone::Danger.ink(t);
        let mark = GutterLineFill::line(problem.line).left_bar(3.0, ink);
        input = input.gutter_line_fill(mark.number_color(ink));
    }
    // The editor can only scroll with a fixed height, but how much there is depends on the window.
    col()
        .key("macro-code-scroll")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(no_stick())
        .child(input.build(k).key(CODE))
        .scroll_bar(k)
}

/// Where the caret is, or what is wrong with the code. It always has the same height.
fn status(coder: &Coder, k: &Kit, t: &ThemeTokens) -> El {
    let line = coder.text().map_or(0, |t| t.line_of_byte(t.focus));
    let bar = row()
        .w_full()
        .h(HEAD_HEIGHT)
        .center_y()
        .gap(layout::SPACE_SM);
    let words = |content: String, ink| {
        text(content)
            .key("macro-status")
            .role("status")
            .font(t.ui_small)
            .color(ink)
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .truncate()
    };
    let Some(problem) = &coder.problem else {
        return bar.child(words(format!("Line {}", line + 1), t.text_muted));
    };
    // The line that somebody types is not wrong yet, only unfinished.
    let is_here = problem.line == line;
    let ink = if is_here {
        t.text_muted
    } else {
        base::Tone::Danger.ink(t)
    };
    let target = problem.line;
    let go = small("Go to line")
        .disabled(is_here)
        .on_press(move |s: &mut AppState, tx: &mut Tx| code::show_line(s, target, tx))
        .build(k)
        .key("macro-go-to-line");
    let message = format!("Line {}: {}", problem.line + 1, problem.text);
    bar.child(words(message.clone(), ink).help(message))
        .child(go)
}

/// The question in place of the usual buttons.
fn question(v: &SheetView, coder: &Coder, asks: &Ask, k: &Kit, t: &ThemeTokens) -> El {
    let words = |content: String| {
        text(content)
            .key("macro-question")
            .font(t.body)
            .color(t.text_base)
            .shrink()
            .min_w(0.0)
            .wrap()
    };
    let cancel = |label: &str, key: &str| {
        base::secondary_button(label)
            .on_press(code::stop_asking)
            .build(k)
            .key(key)
    };
    match asks {
        Ask::Leave(then) => {
            let (kept, lost) = (then.clone(), then.clone());
            dialog_footer([
                words("Save the changes to the code?".into()),
                cancel("Keep editing", "macro-keep-editing"),
                base::secondary_button("Don't save")
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        code::give_up(s, lost.clone(), tx);
                    })
                    .build(k)
                    .key("macro-give-up"),
                base::primary_button("Save")
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        code::save_and(s, kept.clone(), tx);
                    })
                    .build(k)
                    .default_button()
                    .key("macro-save-first"),
            ])
        }
        Ask::Delete => dialog_footer([
            words(format!(
                "Delete {} with all its code? You can undo this in the workbook.",
                coder.module
            )),
            cancel("Keep it", "macro-keep-module"),
            base::danger_button("Delete")
                .on_press(code::delete)
                .build(k)
                .key("macro-delete-now"),
        ]),
        Ask::Name(what, edit) => {
            let (label, action) = match what {
                Naming::Module => ("Name of the new module", "Add"),
                Naming::Class => ("Name of the new class", "Add"),
                Naming::Rename => ("New name", "Rename"),
            };
            dialog_footer([
                words(label.into()),
                FilledField::new(edit)
                    .label(label)
                    .width(200.0)
                    .invalid(v.error.is_some())
                    .on_edit(name)
                    .on_submit(code::give_name)
                    .build(k, t)
                    .key(code::NAME),
                cancel("Cancel", "macro-no-name"),
                base::primary_button(action)
                    .disabled(edit.text.trim().is_empty())
                    .on_press(code::give_name)
                    .build(k)
                    .key("macro-give-name"),
            ])
        }
    }
}

fn name(s: &mut AppState) -> &mut TextEdit {
    let shown = s.preview_ui.sheet.as_deref_mut();
    let coder = shown.and_then(|v| code::coder_of(&mut v.shown_macros));
    match coder.and_then(|c| c.asks.as_mut()) {
        Some(Ask::Name(_, edit)) => edit,
        _ => &mut s.preview_ui.retired_field,
    }
}

fn buttons(v: &SheetView, macros: &Macros, coder: &Coder, k: &Kit) -> El {
    let leave = |then: Then| move |s: &mut AppState, tx: &mut Tx| code::leave(s, then.clone(), tx);
    let back = base::secondary_button("Back to the list")
        .on_press(leave(Then::List))
        .build(k)
        .key(BACK);
    let close = base::secondary_button("Close")
        .on_press(leave(Then::Close))
        .build(k)
        .key(CLOSE);
    let run = v.cannot_run().is_none().then(|| {
        let here = coder.macro_at_caret().filter(|_| coder.problem.is_none());
        let (label, help) = match here {
            Some(name) => (
                format!("Run {name}"),
                "Runs the macro that the cursor is in",
            ),
            None if coder.problem.is_some() => ("Run".into(), "Correct the mistake first"),
            None => ("Run".into(), "Put the cursor into a macro to run it"),
        };
        base::secondary_button(label)
            .disabled(here.is_none() || v.is_changing())
            .on_press(code::run)
            .build(k)
            .key("macro-run-here")
            .help(help)
    });
    let save = v.can_change_code().then(|| {
        base::primary_button("Save")
            .disabled(v.is_changing() || !coder.has_changes(macros))
            .on_press(code::save)
            .build(k)
            .key("macro-save")
    });
    dialog_footer([Some(back), Some(close), run, save].into_iter().flatten())
}

pub(super) fn dialog(
    v: &SheetView,
    macros: &Macros,
    coder: &Coder,
    k: &Kit,
    t: &ThemeTokens,
) -> Parts {
    let mut parts = Vec::new();
    if let Some(reason) = v.cannot_run() {
        parts.push(note(reason, base::Tone::Warning, k, t).key("macro-reason"));
    } else if macros.is_signed && !coder.may_unsign {
        let words = "These macros have a digital signature. It is only valid for this code, so it is removed when you change the code.";
        let agree = small("Change the code")
            .on_press(code::allow_unsigned)
            .build(k)
            .key("macro-unsign");
        parts.push(
            note(words, base::Tone::Warning, k, t)
                .key("macro-signed")
                .child(agree),
        );
    }
    let bar = find_bar(coder, k, t);
    let pane = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .child(head(v, macros, coder, k, t))
        .children(bar)
        .child(
            col()
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .padding(1.0)
                .radius(layout::RADIUS_MD)
                .border(1.0, t.border_muted)
                .clip_rounded(layout::RADIUS_MD)
                .child(editor(v, coder, k, t)),
        )
        .child(status(coder, k, t));
    parts.push(
        row()
            .key("macro-code-pane")
            .w_full()
            .h(HEIGHT)
            .shrink()
            .min_h(0.0)
            .gap(layout::SPACE_MD)
            .child(modules(v, macros, coder, k, t))
            .child(pane),
    );
    if let Some(error) = &v.error {
        parts.push(note(error.clone(), base::Tone::Danger, k, t).key("macro-trouble"));
    }
    parts.push(match &coder.asks {
        Some(asks) => question(v, coder, asks, k, t),
        None => buttons(v, macros, coder, k),
    });
    let content = body(parts)
        .shrink()
        .min_h(0.0)
        .on_key_preview(|s: &mut AppState, ev, tx| {
            if ev.is_command('s') {
                code::save(s);
            } else if ev.is_command('f') {
                code::open_find(s, tx);
            } else if ev.is_command('g') {
                code::step(s, !ev.mods.shift, tx);
            } else if ev.key == Key::Enter && ev.mods.shift && tx.focus_within(code::FIND) {
                code::step(s, false, tx);
            } else if ev.key == Key::Function(5) {
                code::run(s, tx);
            } else {
                return false;
            }
            true
        });
    (format!("Code in {}", v.name), None, content)
}
