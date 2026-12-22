//! Keys, the pointer, the clipboard, and input methods for the pages of a Word document.

use std::sync::Arc;

use cowork_office::docs::edit::ListKind;
use cowork_office::docs::session::{Clip, Motion, Session, Side, Toggle};
use cowork_office::html;
use rune::{ClipboardContent, Drag, Ime, Key, KeyEvent, Phase, PointerEvent, TextEdit, Tx};

use super::{Find, Menu, Slot, edit, settle};
use crate::actions::NativeCommand;
use crate::state::AppState;
use crate::views::preview::office::handle_key;

const MAC: bool = cfg!(target_os = "macos");

/// Left and Right go by the direction of the paragraph, as the words in it do.
fn motion(ev: &KeyEvent, right_to_left: bool) -> Option<Motion> {
    let by_word = if MAC { ev.mods.alt } else { ev.mods.ctrl };
    let far = MAC && ev.mods.cmd;
    let whole = ev.mods.cmd || ev.mods.ctrl;
    let side = match ev.key {
        Key::Left if right_to_left => Side::Forward,
        Key::Right if right_to_left => Side::Back,
        Key::Left | Key::Up | Key::Home => Side::Back,
        Key::Right | Key::Down | Key::End => Side::Forward,
        _ => return None,
    };
    Some(match ev.key {
        Key::Left | Key::Right if far => Motion::Line(side),
        Key::Left | Key::Right if by_word => Motion::Word(side),
        Key::Left | Key::Right => Motion::Character(side),
        Key::Home | Key::End if whole => Motion::Document(side),
        Key::Home | Key::End => Motion::Line(side),
        Key::Up | Key::Down if far => Motion::Document(side),
        Key::Up | Key::Down if by_word => Motion::Paragraph(side),
        Key::Up => Motion::Up,
        _ => Motion::Down,
    })
}

pub(super) fn key(s: &mut AppState, slot: Slot, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(word) = slot.get_mut(s) else {
        return false;
    };
    let editable = word.editable;
    if let Some(motion) = motion(ev, word.session.is_right_to_left()) {
        // Without a caret on show, plain arrows scroll.
        if !editable && !(ev.mods.shift && word.session.has_selection()) {
            return false;
        }
        word.session.go(motion, ev.mods.shift);
        settle(s, slot, true, tx);
        return true;
    }
    if ev.is_command('a') {
        word.session.select_all();
        settle(s, slot, false, tx);
        return true;
    }
    if ev.is_command('c') {
        copy(s, slot, tx);
        return true;
    }
    if ev.is_command('f') {
        open_find(s, slot, tx);
        return true;
    }
    if ev.is_command('g') && word.find.is_some() {
        step(s, slot, !ev.mods.shift, tx);
        return true;
    }
    if !editable {
        return false;
    }
    if ev.is_command('s') || ev.key == Key::Escape {
        return handle_key(s, ev, tx);
    }
    if let Key::Command(c) = ev.key {
        return command(s, c, ev, tx);
    }
    let by_word = if MAC { ev.mods.alt } else { ev.mods.ctrl };
    match &ev.key {
        Key::Text(text) if !ev.is_command_chord() => edit(s, tx, |doc| doc.insert(text)),
        Key::Enter if ev.mods.cmd || ev.mods.ctrl => edit(s, tx, |doc| doc.insert_page_break()),
        Key::Enter if ev.mods.shift => edit(s, tx, |doc| doc.line_break()),
        Key::Enter => edit(s, tx, |doc| doc.enter()),
        Key::Backspace if MAC && ev.mods.cmd => edit(s, tx, |doc| {
            if !doc.has_selection() {
                doc.go(Motion::Line(Side::Back), true);
            }
            doc.delete_selection()
        }),
        Key::Backspace => edit(s, tx, |doc| doc.delete(Side::Back, by_word)),
        Key::Delete => edit(s, tx, |doc| doc.delete(Side::Forward, by_word)),
        Key::Tab => edit(s, tx, |doc| doc.tab(ev.mods.shift)),
        _ => return false,
    }
    true
}

fn command(s: &mut AppState, c: char, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let (shift, alt) = (ev.mods.shift, ev.mods.alt);
    match c.to_ascii_lowercase() {
        '0' if alt => edit(s, tx, |doc| doc.set_style("Normal")),
        c @ '1'..='6' if alt => edit(s, tx, |doc| doc.set_style(&format!("Heading {c}"))),
        'm' if alt => super::panels::write_comment(s, None, tx),
        _ if alt => return false,
        'b' => edit(s, tx, |doc| doc.toggle(Toggle::Bold)),
        'i' => edit(s, tx, |doc| doc.toggle(Toggle::Italic)),
        'u' => edit(s, tx, |doc| doc.toggle(Toggle::Underline)),
        'x' if shift => edit(s, tx, |doc| doc.toggle(Toggle::Strike)),
        'x' => cut(s, tx),
        'v' => paste(tx, !shift),
        'z' if shift => edit(s, tx, |doc| doc.redo().map(drop)),
        'z' => edit(s, tx, |doc| doc.undo().map(drop)),
        'y' => edit(s, tx, |doc| doc.redo().map(drop)),
        'k' => super::panels::open_link(s, tx),
        '7' if shift => edit(s, tx, |doc| doc.toggle_list(ListKind::Number)),
        '8' if shift => edit(s, tx, |doc| doc.toggle_list(ListKind::Bullet)),
        _ => return false,
    }
    true
}

pub(super) fn copy(s: &mut AppState, slot: Slot, tx: &mut Tx) {
    if let Some(word) = slot.get_mut(s)
        && let Some(clip) = word.session.copy()
    {
        put_on_clipboard(s, clip, tx);
    }
}

/// Other programs get the text and its formatting. Documents here get everything.
fn put_on_clipboard(s: &mut AppState, clip: Clip, tx: &mut Tx) {
    match clip.html() {
        Some(html) => tx.copy_rich(ClipboardContent::new(clip.text()).with_html(html)),
        None => tx.copy(clip.text()),
    }
    s.preview_ui.word_clip = Some(clip);
}

pub(super) fn cut(s: &mut AppState, tx: &mut Tx) {
    let mut cut = None;
    edit(s, tx, |doc| {
        cut = doc.cut()?;
        Ok(())
    });
    if let Some(clip) = cut {
        put_on_clipboard(s, clip, tx);
    }
}

/// Pastes with formatting, or as plain text. What was copied in a document here comes with
/// everything in it, as long as it is still what the clipboard holds.
pub(super) fn paste(tx: &mut Tx, formatted: bool) {
    tx.read_clipboard(move |s: &mut AppState, content, tx| {
        if Slot::Editor.get(s).is_none() {
            return;
        }
        let text = content.text().replace("\r\n", "\n");
        let from_web = content.html().filter(|_| formatted);
        let clip = s.preview_ui.word_clip.clone();
        if let Some(clip) = clip.filter(|c| c.is_on_clipboard(&text, from_web)) {
            paste_with_note(s, tx, |doc| doc.paste(&clip));
            return;
        }
        let rich = from_web.map(html::read).filter(html::Rich::has_content);
        if let Some(rich) = rich {
            paste_with_note(s, tx, |doc| doc.paste_rich(&rich));
        } else if !text.is_empty() {
            edit(s, tx, |doc| doc.insert(&text));
        } else if let Some(image) = content.image() {
            let png = Arc::from(image.png());
            edit(s, tx, |doc| doc.insert_picture("Pasted picture.png", png));
        }
    });
}

/// A paste that says what it had to leave out.
fn paste_with_note(
    s: &mut AppState,
    tx: &mut Tx,
    paste: impl FnOnce(&mut Session) -> Result<Option<String>, String>,
) {
    let mut note = None;
    edit(s, tx, |doc| {
        note = paste(doc)?;
        Ok(())
    });
    if let Some(note) = note
        && let Some(word) = Slot::Editor.get_mut(s)
    {
        word.problem = Some(note);
    }
}

/// Opens the search with the selected words in it.
pub(super) fn open_find(s: &mut AppState, slot: Slot, tx: &mut Tx) {
    let Some(word) = slot.get_mut(s) else {
        return;
    };
    let selected = word.session.selected_text();
    let find = word.find.get_or_insert_with(Find::default);
    if !selected.is_empty() && !selected.contains('\n') {
        find.query = TextEdit::new(&selected);
    }
    find.query.set_selection(0, find.query.text.len());
    word.menu = None;
    word.search();
    let caret = word
        .session
        .selection()
        .into_iter()
        .next()
        .or(word.session.caret());
    if let (Some(caret), Some(find)) = (caret, &word.find) {
        // Start with the first match that isn't above the caret.
        let place =
            |spot: &cowork_office::docs::session::PageRect| (spot.page, spot.rect.y, spot.rect.x);
        let next = find.found.iter().position(|m| {
            word.session
                .match_rects(m)
                .first()
                .is_some_and(|at| place(at) >= place(&caret))
        });
        if let Some(find) = &mut word.find {
            find.at = next.unwrap_or(0);
        }
    }
    tx.focus_when_shown(slot.key("find"), false);
}

/// Goes to the match being looked at, or to the one after or before it.
pub(super) fn step(s: &mut AppState, slot: Slot, forward: bool, tx: &mut Tx) {
    let Some(word) = slot.get_mut(s) else {
        return;
    };
    word.search();
    let Some(find) = word.find.as_mut().filter(|f| !f.found.is_empty()) else {
        return;
    };
    let count = find.found.len();
    let here = &find.found[find.at];
    let selected = word.session.anchor().block == here.block
        && word.session.anchor().offset == here.start
        && word.session.focus().offset == here.end;
    if selected {
        find.at = if forward {
            (find.at + 1) % count
        } else {
            (find.at + count - 1) % count
        };
    }
    let found = find.found[find.at].clone();
    word.session.select(&found);
    settle(s, slot, true, tx);
}

pub(super) fn drag(s: &mut AppState, slot: Slot, page: usize, d: &mut Drag, tx: &mut Tx) {
    let Some(word) = slot.get_mut(s) else {
        return;
    };
    let placed = Arc::clone(word.session.placed());
    let (page, x, y) = word.view.place(&placed, page, d.x, d.y);
    match d.phase {
        Phase::Down => {
            word.menu = None;
            word.composing = None;
            word.session.press(page, x, y, d.clicks, d.press_mods.shift);
            tx.focus(slot.key("pages"), false);
            settle(s, slot, false, tx);
        }
        Phase::Move => {
            let moved = (d.x - d.start_x).hypot(d.y - d.start_y) > 3.;
            if d.clicks > 1 || !moved {
                tx.live_only();
                return;
            }
            word.session.press(page, x, y, 1, true);
            settle(s, slot, true, tx);
        }
        Phase::Up => {
            // A link opens with a plain click while reading, and with Command or Ctrl while editing.
            let held = d.press_mods.cmd || d.press_mods.ctrl;
            if d.clicks == 1 && !word.session.has_selection() && (held || !word.editable) {
                open_link_here(s, slot);
            }
        }
    }
}

/// Opens the web address under the caret in the browser.
pub(super) fn open_link_here(s: &mut AppState, slot: Slot) {
    let link = slot.get(s).and_then(|w| w.session.look().link);
    if let Some(link) = link.filter(|l| {
        ["https://", "http://", "mailto:"]
            .iter()
            .any(|start| l.starts_with(start))
    }) {
        s.send_native(NativeCommand::OpenExternalUrl(link));
    }
}

pub(super) fn context_menu(
    s: &mut AppState,
    slot: Slot,
    page: usize,
    at: PointerEvent,
    tx: &mut Tx,
) {
    let Some(word) = slot.get_mut(s) else {
        return;
    };
    let placed = Arc::clone(word.session.placed());
    let (page, x, y) = word.view.place(&placed, page, at.x, at.y);
    // A press on the selection keeps it.
    if !word.session.selects(page, x, y) {
        word.session.press(page, x, y, 1, false);
    }
    word.menu = Some(Menu::Context([at.window_x, at.window_y]));
    tx.focus(slot.key("pages"), false);
    settle(s, slot, false, tx);
}

/// Text from an input method, which reaches the app because the caret is drawn here.
pub(crate) fn on_ime(s: &mut AppState, ime: &Ime, tx: &mut Tx) -> bool {
    let Some(word) = Slot::Editor.get_mut(s).filter(|w| w.focused) else {
        return false;
    };
    match ime {
        Ime::Preedit(text, ..) => word.composing = Some(text.clone()).filter(|t| !t.is_empty()),
        Ime::Commit(text) => edit(s, tx, |doc| doc.insert(text)),
        _ => return false,
    }
    true
}
