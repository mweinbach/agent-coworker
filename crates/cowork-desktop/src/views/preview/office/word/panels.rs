//! What surrounds the pages: the search, the link field, the comments, and the editor's frame.

use cowork_office::docs::edit::{Comment, Tracked};
use cowork_office::docs::session::Session;
use rune::{El, Key, ScrollSpec, TextEdit, Tx, col, row, text};
use rune_kit::{ControlSize, Kit, TextArea, TextInput};

use super::{Draft, Find, Slot, Word, bar, choose, edit, input, pages, settle};
use crate::state::AppState;
use crate::theme::ThemeTokens;
use crate::views::base::{
    FilledField, FilledInput, LinkButton, ToolbarButton, content_card, filled_text_area,
    ghost_button, hairline, icons, primary_button, secondary_button, soft_badge, vertical_hairline,
};
use crate::views::preview::office::view::{notice, save_buttons};
use crate::views::preview::office::{OfficeEditor, older};

/// Narrower than this, the comments go below the pages.
const SIDE_BY_SIDE: f32 = 700.;
const COMMENTS: f32 = 252.;
/// Most tracked edits listed at once. Settling some makes room for the next.
const MAX_CHANGES: usize = 100;

/// The frame of the Word editor.
pub(in crate::views::preview::office) fn editor(
    s: &AppState,
    e: &OfficeEditor,
    word: &Word,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let mut pane = col()
        .key("office-editor")
        .w_full()
        .h_full()
        .min_w(0.)
        .min_h(0.)
        .fill(t.panel_bg)
        .child(bar::toolbar(word, k, t))
        .child(hairline(t));
    if let Some(question) = older::question(e, k, t) {
        pane = pane.child(question);
    } else if e.leave.is_some() || e.error.is_some() {
        pane = pane.child(notice(e, k, t));
    } else if let Some(old) = &e.old {
        pane = pane.children(older::banner(old, &e.path, k, t));
    }
    if let Some(problem) = &word.problem {
        pane = pane.child(problem_row(problem, Slot::Editor, k, t));
    }
    if let Some(find) = &word.find {
        pane = pane.child(find_bar(find, Slot::Editor, true, k, t));
    }
    if let Some(link) = &word.link {
        pane = pane.child(link_bar(link, word.session.look().link.is_some(), k, t));
    }
    let (status, color) = if e.busy() {
        ("", t.text_muted)
    } else if e.dirty() {
        ("Unsaved changes", t.accent)
    } else {
        (e.outcome, t.text_muted)
    };
    let mut foot = row()
        .w_full()
        .items_center()
        .pl(14.)
        .pr(8.)
        .py(5.)
        .gap(10.)
        .child(
            text(bar::place(word))
                .key("office-place")
                .font(t.caption)
                .color(t.text_muted)
                .truncate()
                .grow(1.),
        );
    if word.session.tracking() {
        foot = foot.child(soft_badge(k, t, "Tracking changes"));
    }
    pane.child(beside(s, word, Slot::Editor, k, t))
        .child(hairline(t))
        .child(
            foot.child(text(status).font(t.caption).color(color))
                .child(save_buttons(e, k)),
        )
}

/// The pages, with the comments next to them.
pub(super) fn beside(s: &AppState, word: &Word, slot: Slot, k: &Kit, t: &ThemeTokens) -> El {
    let pages = pages::pages(s, word, slot, k, t);
    let shown = word.comments_shown() || word.draft.is_some();
    let wide = word.wide.is_none_or(|w| w >= SIDE_BY_SIDE);
    let frame = if wide { row().items_stretch() } else { col() };
    let mut frame = frame
        .key(slot.key("frame"))
        .grow(1.)
        .shrink()
        .w_full()
        .min_w(0.)
        .min_h(0.)
        .on_layout_tx(
            move |s: &mut AppState, [_, _, w, _], tx| match slot.get_mut(s) {
                Some(word)
                    if word.wide.is_none_or(|had| {
                        [SIDE_BY_SIDE, bar::NARROW]
                            .iter()
                            .any(|edge| (had >= *edge) != (w >= *edge))
                    }) =>
                {
                    word.wide = Some(w);
                    tx.instant();
                }
                _ => tx.live_only(),
            },
        )
        .child(pages);
    if shown {
        frame = if wide {
            frame
                .child(vertical_hairline(t).h_full())
                .child(comments(word, slot, k, t).w(COMMENTS).h_full())
        } else {
            frame
                .child(hairline(t))
                .child(comments(word, slot, k, t).w_full().max_h(210.))
        };
    }
    frame
}

pub(super) fn problem_row(problem: &str, slot: Slot, k: &Kit, t: &ThemeTokens) -> El {
    row()
        .key(slot.key("problem"))
        .w_full()
        .items_center()
        .gap(8.)
        .pl(14.)
        .pr(8.)
        .py(4.)
        .fill(t.fill_soft)
        .role("alert")
        .child(
            text(problem)
                .font(t.ui_small)
                .color(t.danger)
                .wrap()
                .grow(1.)
                .shrink()
                .min_w(0.),
        )
        .child(bar::close_button("Dismiss", k, t, move |s, _| {
            if let Some(word) = slot.get_mut(s) {
                word.problem = None;
            }
        }))
}

fn strip(key: String, t: &ThemeTokens) -> El {
    row()
        .key(key)
        .w_full()
        .min_w(0.)
        .items_center()
        .flex_wrap()
        .gap(6.)
        .px(10.)
        .py(6.)
        .border_sides([0., 0., 1., 0.], t.border_muted)
}

pub(super) fn find_bar(find: &Find, slot: Slot, replace: bool, k: &Kit, t: &ThemeTokens) -> El {
    let none = find.found.is_empty();
    let count = if find.query.text.is_empty() {
        String::new()
    } else if none {
        "No matches".into()
    } else {
        format!("{} of {}", find.at + 1, find.found.len())
    };
    let input = TextInput::new(&find.query)
        .label("Find")
        .placeholder("Find")
        .leading_icon(&icons::SEARCH)
        .on_edit(
            move |s: &mut AppState| match slot.get(s).is_some_and(|w| w.find.is_some()) {
                true => {
                    &mut slot
                        .get_mut(s)
                        .and_then(|w| w.find.as_mut())
                        .expect("open search")
                        .query
                }
                false => &mut s.preview_ui.retired_field,
            },
        )
        .on_change(move |s: &mut AppState, tx: &mut Tx| {
            if let Some(word) = slot.get_mut(s) {
                word.search();
            }
            show_match(s, slot, tx);
        })
        .on_submit(move |s: &mut AppState, tx: &mut Tx| input::step(s, slot, true, tx));
    let query = FilledInput::new(input, &find.query)
        .width(180.)
        .build(k, t)
        .key(slot.key("find"));
    let first = row()
        .w_full()
        .items_center()
        .gap(6.)
        .child(query)
        .child(
            ToolbarButton::new(&bar::UP, "Previous match")
                .help("Previous match")
                .disabled(none)
                .on_click_tx(move |s, tx| input::step(s, slot, false, tx))
                .build(k, t),
        )
        .child(
            ToolbarButton::new(&bar::DOWN, "Next match")
                .help("Next match")
                .disabled(none)
                .on_click_tx(move |s, tx| input::step(s, slot, true, tx))
                .build(k, t)
                .key(slot.key("find-next")),
        )
        .child(
            text(count)
                .key(slot.key("find-count"))
                .font(t.ui_small)
                .color(t.text_muted),
        )
        .child(rune::el().grow(1.))
        .child(bar::close_button("Close search", k, t, move |s, tx| {
            close_find(s, slot, tx)
        }));
    let mut bar = col()
        .key(slot.key("find-bar"))
        .w_full()
        .gap(6.)
        .px(10.)
        .py(6.)
        .border_sides([0., 0., 1., 0.], t.border_muted)
        .on_escape(move |s: &mut AppState, tx| close_find(s, slot, tx))
        .on_key(move |s: &mut AppState, ev, tx| {
            if ev.key == Key::Enter && ev.mods.shift {
                input::step(s, slot, false, tx);
            } else if ev.is_command('g') {
                input::step(s, slot, !ev.mods.shift, tx);
            } else {
                return false;
            }
            true
        })
        .child(first);
    if replace {
        let second = row()
            .w_full()
            .items_center()
            .gap(6.)
            .child(
                FilledField::new(&find.with)
                    .label("Replace with")
                    .placeholder("Replace with")
                    .width(180.)
                    .on_edit(
                        |s| match Slot::Editor.get(s).is_some_and(|w| w.find.is_some()) {
                            true => {
                                &mut Slot::Editor
                                    .get_mut(s)
                                    .and_then(|w| w.find.as_mut())
                                    .expect("open search")
                                    .with
                            }
                            false => &mut s.preview_ui.retired_field,
                        },
                    )
                    .on_submit(replace_one)
                    .build(k, t)
                    .key("office-replace-with"),
            )
            .child(
                ghost_button("Replace")
                    .control_size(ControlSize::Small)
                    .disabled(none)
                    .on_press(replace_one)
                    .build(k)
                    .key("office-replace"),
            )
            .child(
                ghost_button("Replace all")
                    .control_size(ControlSize::Small)
                    .disabled(none)
                    .on_press(replace_all)
                    .build(k)
                    .key("office-replace-all"),
            );
        bar = bar.child(second);
    }
    bar
}

fn close_find(s: &mut AppState, slot: Slot, tx: &mut Tx) {
    if let Some(word) = slot.get_mut(s) {
        word.find = None;
    }
    tx.focus(slot.key("pages"), false);
}

fn show_match(s: &AppState, slot: Slot, tx: &mut Tx) {
    if let Some(word) = slot.get(s)
        && let Some(found) = word.find.as_ref().and_then(|f| f.found.get(f.at))
        && let Some(spot) = word.session.match_rects(found).first()
    {
        word.view
            .reveal(word.session.placed(), spot, slot.key("pages"), tx);
    }
}

fn replace_one(s: &mut AppState, tx: &mut Tx) {
    let Some(word) = Slot::Editor.get_mut(s) else {
        return;
    };
    word.search();
    let Some((found, with)) = word
        .find
        .as_ref()
        .and_then(|f| Some((f.found.get(f.at)?.clone(), f.with.text.clone())))
    else {
        return;
    };
    edit(s, tx, |doc| doc.replace(&found, &with));
    // Skip what was just put in, which can contain the searched words itself.
    if let Some(word) = Slot::Editor.get_mut(s) {
        let end = found.start + with.len();
        if let Some(find) = &mut word.find
            && let Some(next) = find
                .found
                .iter()
                .enumerate()
                .skip(find.at)
                .find_map(|(i, m)| (m.block != found.block || m.start >= end).then_some(i))
        {
            find.at = next;
        }
    }
    show_match(s, Slot::Editor, tx);
    keep_keyboard(s, tx);
}

fn replace_all(s: &mut AppState, tx: &mut Tx) {
    let Some((query, with)) = Slot::Editor
        .get(s)
        .and_then(|w| w.find.as_ref())
        .map(|f| (f.query.text.clone(), f.with.text.clone()))
    else {
        return;
    };
    edit(s, tx, |doc| doc.replace_all(&query, &with).map(drop));
    keep_keyboard(s, tx);
}

/// Without a match the buttons are off, and one that was just pressed would lose the keyboard.
fn keep_keyboard(s: &AppState, tx: &mut Tx) {
    let find = Slot::Editor.get(s).and_then(|w| w.find.as_ref());
    if find.is_some_and(|f| f.found.is_empty()) {
        tx.focus(Slot::Editor.key("find"), false);
    }
}

/// Asks for the address of the selected words, or changes the link the caret is in.
pub(super) fn open_link(s: &mut AppState, tx: &mut Tx) {
    let Some(word) = Slot::Editor.get_mut(s) else {
        return;
    };
    word.menu = None;
    let mut field = TextEdit::new(word.session.look().link.unwrap_or_default());
    field.set_selection(0, field.text.len());
    word.link = Some(field);
    tx.focus_when_shown("office-link", false);
}

fn put_link(s: &mut AppState, tx: &mut Tx) {
    let Some(field) = Slot::Editor.get_mut(s).and_then(|w| w.link.take()) else {
        return;
    };
    let typed = field.text.trim();
    let known = ["#", "mailto:", "http://", "https://"];
    let address = if typed.is_empty() {
        "none".into()
    } else if known.iter().any(|start| typed.starts_with(start)) {
        typed.to_owned()
    } else if typed.contains('@') && !typed.contains('/') {
        format!("mailto:{typed}")
    } else {
        format!("https://{typed}")
    };
    choose(s, tx, |doc| doc.link(&address));
}

fn link_bar(field: &TextEdit, has_link: bool, k: &Kit, t: &ThemeTokens) -> El {
    let close = |s: &mut AppState, tx: &mut Tx| {
        if let Some(word) = Slot::Editor.get_mut(s) {
            word.link = None;
        }
        tx.focus(Slot::Editor.key("pages"), false);
    };
    let mut bar = strip("office-link-bar".into(), t)
        .on_escape(close)
        .child(
            FilledField::new(field)
                .label("Web address")
                .placeholder("https://")
                .width(280.)
                .on_edit(
                    |s| match Slot::Editor.get(s).is_some_and(|w| w.link.is_some()) {
                        true => Slot::Editor
                            .get_mut(s)
                            .and_then(|w| w.link.as_mut())
                            .expect("open link field"),
                        false => &mut s.preview_ui.retired_field,
                    },
                )
                .on_submit(put_link)
                .build(k, t)
                .key("office-link"),
        )
        .child(
            primary_button("Apply")
                .control_size(ControlSize::Small)
                .on_press(put_link)
                .build(k)
                .key("office-link-apply"),
        );
    if has_link {
        bar = bar.child(
            ghost_button("Remove link")
                .control_size(ControlSize::Small)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    if let Some(word) = Slot::Editor.get_mut(s) {
                        word.link = None;
                    }
                    choose(s, tx, |doc| doc.link("none"));
                })
                .build(k),
        );
    }
    bar.child(rune::el().grow(1.))
        .child(bar::close_button("Close", k, t, close))
}

/// Starts a comment on the selection, or an answer to one.
pub(super) fn write_comment(s: &mut AppState, answers: Option<String>, tx: &mut Tx) {
    if let Some(word) = Slot::Editor.get_mut(s) {
        word.menu = None;
        word.draft = Some(Draft {
            answers,
            text: TextEdit::default(),
        });
        tx.focus_when_shown("office-comment-text", false);
    }
}

fn put_comment(s: &mut AppState, tx: &mut Tx) {
    let Some(word) = Slot::Editor.get_mut(s) else {
        return;
    };
    let Some(draft) = word.draft.take_if(|d| !d.text.text.trim().is_empty()) else {
        return;
    };
    word.comments = Some(true);
    let text = draft.text.text.trim().to_owned();
    choose(s, tx, |doc| match &draft.answers {
        Some(id) => doc.reply(id, &text),
        None => doc.comment(&text),
    });
}

fn draft_box(draft: &Draft, k: &Kit, t: &ThemeTokens) -> El {
    let label = if draft.answers.is_some() {
        "Reply"
    } else {
        "New comment"
    };
    let area = TextArea::new(&draft.text)
        .label(label)
        .placeholder(label)
        .rows(3)
        .on_edit(|s: &mut AppState| {
            if Slot::Editor.get(s).is_some_and(|w| w.draft.is_some()) {
                &mut Slot::Editor
                    .get_mut(s)
                    .and_then(|w| w.draft.as_mut())
                    .expect("open comment")
                    .text
            } else {
                &mut s.preview_ui.retired_field
            }
        });
    let drop = |s: &mut AppState, tx: &mut Tx| {
        if let Some(word) = Slot::Editor.get_mut(s) {
            word.draft = None;
        }
        tx.focus(Slot::Editor.key("pages"), false);
    };
    col()
        .key("office-comment-draft")
        .w_full()
        .gap(6.)
        .on_escape(drop)
        .child(filled_text_area(area, &draft.text, k, t).key("office-comment-text"))
        .child(
            row()
                .gap(6.)
                .child(
                    primary_button(if draft.answers.is_some() {
                        "Reply"
                    } else {
                        "Comment"
                    })
                    .control_size(ControlSize::Small)
                    .disabled(draft.text.text.trim().is_empty())
                    .on_press(put_comment)
                    .build(k)
                    .key("office-comment-put"),
                )
                .child(
                    secondary_button("Cancel")
                        .control_size(ControlSize::Small)
                        .on_press(drop)
                        .build(k),
                ),
        )
}

/// Who did something and on which day.
fn signed(author: &str, date: &str, badge: Option<El>, t: &ThemeTokens) -> El {
    // "2026-03-04T10:15:00Z" reads as its day.
    let day = date.split('T').next().unwrap_or_default();
    row()
        .w_full()
        .items_center()
        .gap(6.)
        .child(
            text(if author.is_empty() { "Unknown" } else { author })
                .font(t.label)
                .color(t.text_base)
                .truncate()
                .grow(1.)
                .shrink()
                .min_w(0.),
        )
        .children(badge)
        .child(text(day).font(t.caption).color(t.text_faint))
}

fn said(comment: &Comment, k: &Kit, t: &ThemeTokens) -> El {
    let badge = comment.resolved.then(|| soft_badge(k, t, "Resolved"));
    col()
        .w_full()
        .gap(2.)
        .child(signed(&comment.author, &comment.date, badge, t))
        .child(
            text(comment.text.as_str())
                .font(t.ui_small)
                .color(t.text_base)
                .wrap(),
        )
}

fn go_to(s: &mut AppState, slot: Slot, id: &str, tx: &mut Tx) {
    let Some(word) = slot.get_mut(s) else {
        return;
    };
    let spot = word
        .session
        .comment_rects()
        .into_iter()
        .find_map(|(of, spot)| (of == id).then_some(spot));
    if let Some(spot) = spot {
        let y = spot.rect.y + spot.rect.h / 2.;
        word.session
            .press(spot.page, spot.rect.x + 0.5, y, 1, false);
        settle(s, slot, true, tx);
    }
    if let Some(word) = slot.get_mut(s) {
        word.active_comment = Some(id.to_owned());
    }
}

fn thread(
    word: &Word,
    first: &Comment,
    all: &[Comment],
    slot: Slot,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let active = word.active_comment.as_deref() == Some(first.id.as_str());
    let id = first.id.clone();
    let mut card = col().w_full().gap(8.);
    if !first.quote.is_empty() {
        card = card.child(
            text(first.quote.as_str())
                .font(t.caption)
                .color(t.text_muted)
                .truncate(),
        );
    }
    card = card.child(said(first, k, t));
    for answer in all
        .iter()
        .filter(|c| c.parent.as_deref() == Some(&first.id))
    {
        card = card.child(
            col()
                .w_full()
                .pl(10.)
                .border_sides([0., 0., 0., 2.], t.border_muted)
                .child(said(answer, k, t)),
        );
    }
    if word.editable {
        let answering = word
            .draft
            .as_ref()
            .filter(|d| d.answers.as_deref() == Some(&first.id));
        if let Some(draft) = answering {
            card = card.child(draft_box(draft, k, t));
        } else {
            let change = |label: &str, what: fn(&mut Session, &str) -> Result<(), String>| {
                let id = first.id.clone();
                LinkButton::new(label)
                    .on_click_tx(move |s, tx| choose(s, tx, |doc| what(doc, &id)))
                    .build(k, t)
            };
            let answer = first.id.clone();
            card = card.child(
                row()
                    .gap(8.)
                    .child(
                        LinkButton::new("Reply")
                            .on_click_tx(move |s, tx| write_comment(s, Some(answer.clone()), tx))
                            .build(k, t),
                    )
                    .child(if first.resolved {
                        change("Reopen", |doc, id| doc.resolve(id, false))
                    } else {
                        change("Resolve", |doc, id| doc.resolve(id, true))
                    })
                    .child(change("Delete", |doc, id| doc.delete_comment(id))),
            );
        }
    }
    let card = content_card(t, card.padding(10.)).w_full();
    let card = if active {
        card.border(1., t.accent)
    } else {
        card
    };
    card.key(slot.key(&format!("comment-{}", first.id)))
        .on_press(move |s: &mut AppState, tx: &mut Tx| go_to(s, slot, &id, tx))
        .role("group")
        .label("Comment")
}

/// What a tracked change did, and the text it did it to.
fn describe(change: &Tracked) -> (&'static str, String) {
    const LONGEST: usize = 240;
    let what = match change.kind {
        "insertion" => "Added",
        "deletion" => "Removed",
        "moved from here" => "Moved from here",
        "moved here" => "Moved here",
        "paragraph insertion" => "Added a paragraph break",
        "paragraph deletion" => "Removed a paragraph break",
        "row insertion" => "Added a table row",
        "row deletion" => "Removed a table row",
        "cell insertion" => "Added a table cell",
        "cell deletion" => "Removed a table cell",
        _ => "Changed the formatting",
    };
    let mut said = change.text.trim().to_owned();
    if let Some((end, _)) = said.char_indices().nth(LONGEST) {
        said.truncate(end);
        said.push('…');
    }
    (what, said)
}

/// One edit: a change, or the removal and addition that make up a replacement.
fn change_card(parts: &[Tracked], k: &Kit, t: &ThemeTokens) -> El {
    let first = &parts[0];
    let mut card = col()
        .w_full()
        .gap(6.)
        .child(signed(&first.author, &first.date, None, t));
    for part in parts {
        let (what, said) = describe(part);
        let mut line = col()
            .w_full()
            .child(text(what).font(t.caption).color(t.text_muted));
        if !said.is_empty() {
            line = line.child(text(said).font(t.ui_small).color(t.text_base).wrap());
        }
        card = card.child(line);
    }
    let settle_as = |label: &str, accept: bool| {
        let ids: Vec<String> = parts.iter().map(|c| c.id.clone()).collect();
        LinkButton::new(label)
            .on_click_tx(move |s, tx| {
                choose(s, tx, |doc| doc.settle_changes(accept, ids.clone()));
            })
            .build(k, t)
            .key(format!("office-{}-{}", label.to_lowercase(), first.id))
    };
    card = card.child(
        row()
            .gap(8.)
            .child(settle_as("Accept", true))
            .child(settle_as("Reject", false)),
    );
    // The new text of a replacement is what the page can show.
    let target = parts.last().unwrap_or(first).clone();
    content_card(t, card.padding(10.))
        .w_full()
        .key(format!("office-change-{}", first.id))
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            if let Some(word) = Slot::Editor.get_mut(s)
                && let Some(spot) = word.session.change_spot(&target)
            {
                word.session.select(&spot);
                settle(s, Slot::Editor, true, tx);
            }
        })
        .role("group")
        .label("Tracked change")
}

fn change_cards(changes: &[Tracked], k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let edits: Vec<&[Tracked]> = changes.chunk_by(|_, next| next.joined).collect();
    let title = |words: String| text(words).font(t.caption).color(t.text_muted).wrap();
    let mut out = vec![title(match edits.len() {
        1 => "1 tracked change".into(),
        n => format!("{n} tracked changes"),
    })];
    out.extend(
        edits
            .iter()
            .take(MAX_CHANGES)
            .map(|edit| change_card(edit, k, t)),
    );
    if edits.len() > MAX_CHANGES {
        out.push(title(format!(
            "{} more follow once some of these are accepted or rejected.",
            edits.len() - MAX_CHANGES
        )));
    }
    out
}

fn comments(word: &Word, slot: Slot, k: &Kit, t: &ThemeTokens) -> El {
    let all = word.session.comments();
    let mut list = col()
        .key(slot.key("comments"))
        .min_h(0.)
        .fill(t.panel_bg)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .padding(10.)
        .gap(8.)
        .role("list")
        .label(if word.editable {
            "Comments and changes"
        } else {
            "Comments"
        });
    let hint = |words: &str| text(words).font(t.ui_small).color(t.text_muted).wrap();
    if let Some(draft) = word.draft.as_ref().filter(|d| d.answers.is_none()) {
        list = list.child(draft_box(draft, k, t));
    } else if word.editable && word.session.has_selection() {
        list = list.child(
            row().child(
                secondary_button("Comment on the selected text")
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut AppState, tx: &mut Tx| write_comment(s, None, tx))
                    .build(k)
                    .key("office-add-comment"),
            ),
        );
    } else if all.is_empty() && word.changes.is_empty() {
        list = list.child(hint(if word.editable {
            "No comments. Select some text to comment on it."
        } else {
            "No comments."
        }));
    }
    // A reply whose comment is gone still shows, on its own.
    let known = |id: &String| all.iter().any(|c| &c.id == id);
    for first in all.iter().filter(|c| !c.parent.as_ref().is_some_and(known)) {
        list = list.child(thread(word, first, &all, slot, k, t));
    }
    if !word.changes.is_empty() {
        list = list.children(change_cards(&word.changes, k, t));
    }
    list
}
