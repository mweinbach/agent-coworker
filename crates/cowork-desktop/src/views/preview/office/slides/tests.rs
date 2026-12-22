mod animating;
mod copying;
mod long;
mod playing;
mod showing;

use super::super::{open_sample, push_overlays};
use super::*;
use crate::state::{FilePreviewState, WorkspaceRecord};
use cowork_office::render::text::Align;
use rune::{Cx, El, Env, Key, KeyEvent, Mods, Runtime, el};

fn sample() -> Vec<u8> {
    let spec = json!({
        "title": "Plan",
        "slides": [
            {"layout": "title", "title": "Plan"},
            {"layout": "content", "title": "Growth", "body": ["First", "Second"], "notes": "Say hello."},
            {"layout": "table", "title": "Regions", "table": {"rows": [["Region", "Sales"], ["North", "4"]]}}
        ]
    });
    let (deck, _) =
        cowork_office::slides::create(spec.as_object().unwrap(), &Files::default()).unwrap();
    deck.save().unwrap()
}

fn root(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let (kit, t) = crate::theme::build_kit(cx.system_dark(), false, false);
    cx.foreground(t.text_base);
    let Some(p) = s.active_file_preview.as_ref() else {
        return el();
    };
    let mut layer = Vec::new();
    push_overlays(s, &kit, &t, &mut layer);
    el().w_full()
        .h_full()
        .child(crate::views::shell::banners::build_inline_file_preview(
            s, p, &kit, &t, true,
        ))
        .children(layer)
}

fn open_deck() -> Runtime<AppState> {
    open(&sample())
}

fn open(bytes: &[u8]) -> Runtime<AppState> {
    let mut s = AppState {
        scene_mode: true,
        workspaces: vec![WorkspaceRecord::new("ws", "Demo", "/demo", 1)],
        active_workspace_id: Some("ws".into()),
        active_file_preview: Some(FilePreviewState {
            workspace_id: "ws".into(),
            path: "/demo/Plan.pptx".into(),
            title: "Plan.pptx".into(),
            is_binary: true,
            presentation: Some(Box::default()),
            ..Default::default()
        }),
        ..Default::default()
    };
    s.sync_preview_ui();
    open_sample(&mut s, bytes);
    let mut rt = Runtime::new(s, root, (1100., 800.), Env::new(false, 1.));
    rt.frame(0.);
    rt.frame(0.016);
    rt
}

fn deck(rt: &Runtime<AppState>) -> &DeckEditor {
    let office = rt.state.preview_ui.office.as_deref().unwrap();
    office.deck.as_deref().unwrap()
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let [x, y, w, h] = rt
        .presented(key)
        .unwrap_or_else(|| panic!("missing {key}"))
        .0;
    press(rt, [x + w / 2., y + h / 2.], [x + w / 2., y + h / 2.]);
}

fn press(rt: &mut Runtime<AppState>, from: [f32; 2], to: [f32; 2]) {
    rt.pointer_move(from[0], from[1]);
    rt.pointer_down(from[0], from[1]);
    if from != to {
        rt.pointer_move((from[0] + to[0]) / 2., (from[1] + to[1]) / 2.);
        rt.pointer_move(to[0], to[1]);
    }
    rt.pointer_up(to[0], to[1]);
    rt.frame(1.0);
}

fn double_click(rt: &mut Runtime<AppState>, at: [f32; 2]) {
    rt.pointer_move(at[0], at[1]);
    for _ in 0..2 {
        rt.pointer_down(at[0], at[1]);
        rt.pointer_up(at[0], at[1]);
        rt.frame(0.05);
    }
    rt.frame(0.016);
}

/// Where a point of the slide is in the window.
fn on_slide(rt: &Runtime<AppState>, at: [f32; 2]) -> [f32; 2] {
    let [x, y, w, _] = rt.presented("slides-canvas").unwrap().0;
    let zoom = w / deck(rt).now.deck.size().0;
    [x + at[0] * zoom, y + at[1] * zoom]
}

fn middle_of(rt: &Runtime<AppState>, shape: usize) -> [f32; 2] {
    let r = deck(rt).shapes()[shape].rect;
    on_slide(rt, [r.x + r.w / 2., r.y + r.h / 2.])
}

fn key(rt: &mut Runtime<AppState>, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    rt.frame(0.016);
}

fn command() -> Mods {
    Mods {
        ctrl: !cfg!(target_os = "macos"),
        cmd: true,
        ..Default::default()
    }
}

fn type_text(rt: &mut Runtime<AppState>, text: &str) {
    for c in text.chars() {
        key(rt, Key::Text(c.to_string()), Mods::default());
    }
}

/// The whole deck as the agent reads it, after a save and a new start.
fn saved_text(rt: &mut Runtime<AppState>) -> String {
    let office = rt.state.preview_ui.office.as_deref_mut().unwrap();
    let deck = office.deck.as_deref_mut().unwrap().snapshot();
    let bytes = deck.save().unwrap();
    cowork_office::slides::to_text(&bytes, "Plan.pptx").unwrap()
}

#[test]
fn dragging_a_shape_moves_it_and_undo_puts_it_back() {
    let mut rt = open_deck();
    click(&mut rt, "slides-thumb-1");
    assert_eq!(deck(&rt).index(), 1);
    let before = deck(&rt).shapes()[1].rect;
    let from = middle_of(&rt, 1);
    press(&mut rt, from, [from[0] + 60., from[1] + 37.]);
    let after = deck(&rt).shapes()[1].rect;
    assert!(after.x > before.x + 40. && after.y > before.y + 20.);
    assert_eq!((after.w, after.h), (before.w, before.h));
    assert!(deck(&rt).is_dirty());

    key(&mut rt, Key::Command('z'), command());
    assert_eq!(deck(&rt).shapes()[1].rect, before);
    assert!(!deck(&rt).is_dirty());
}

#[test]
fn slides_drawn_in_the_background_arrive_once() {
    let mut rt = open_deck();
    rt.state.scene_mode = false;
    let before = deck(&rt).shapes()[0].rect;
    with(&mut rt.state, |e| {
        let op = json!({
            "op": "set_position", "slide": e.slide, "shape": e.shapes()[0].id, "x": before.x + 25.0
        });
        e.edit(Reach::Slide, vec![op]);
    });
    let is_new = |rt: &Runtime<AppState>| {
        let e = deck(rt);
        e.shapes()[0].rect.x > before.x && e.main.as_ref().map(|p| &p.want) == e.asked.as_ref()
    };
    assert!(!is_new(&rt));
    for _ in 0..500 {
        rt.update_if(poll);
        if is_new(&rt) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(is_new(&rt));
    std::thread::sleep(std::time::Duration::from_millis(200));
    rt.update_if(poll);
    let mut changed = true;
    rt.update_if(|s, tx| {
        changed = poll(s, tx);
        changed
    });
    assert!(!changed);
}

#[test]
fn a_corner_handle_resizes_and_keeps_the_opposite_corner() {
    let mut rt = open_deck();
    click(&mut rt, "slides-thumb-1");
    let at = middle_of(&rt, 1);
    press(&mut rt, at, at);
    let before = deck(&rt).shapes()[1].rect;
    let corner = on_slide(&rt, [before.x + before.w, before.y + before.h]);
    press(&mut rt, corner, [corner[0] - 80., corner[1] - 50.]);
    let after = deck(&rt).shapes()[1].rect;
    assert!(after.w < before.w - 40. && after.h < before.h - 20.);
    assert!((after.x - before.x).abs() < 0.1 && (after.y - before.y).abs() < 0.1);
}

#[test]
fn double_click_types_in_place_and_escape_keeps_the_words() {
    let mut rt = open_deck();
    click(&mut rt, "slides-thumb-1");
    let at = middle_of(&rt, 1);
    double_click(&mut rt, at);
    assert!(deck(&rt).typing.is_some());
    type_text(&mut rt, " and more");
    key(&mut rt, Key::Enter, Mods::default());
    type_text(&mut rt, "Third");
    key(&mut rt, Key::Escape, Mods::default());
    assert!(deck(&rt).typing.is_none());
    let text = saved_text(&mut rt);
    assert!(
        text.contains("First") && text.contains("Second and more") && text.contains("Third"),
        "{text}"
    );
}

#[test]
fn a_new_text_box_left_empty_goes_away() {
    let mut rt = open_deck();
    let count = deck(&rt).shapes().len();
    with(&mut rt.state, DeckEditor::add_text_box);
    rt.frame(0.016);
    assert!(deck(&rt).typing.is_some());
    with(&mut rt.state, DeckEditor::finish_editing);
    assert_eq!(deck(&rt).shapes().len(), count);
    assert!(!deck(&rt).is_dirty());
}

#[test]
fn slides_can_be_added_duplicated_moved_and_deleted() {
    let mut rt = open_deck();
    with(&mut rt.state, |e| {
        e.go_to(1);
        e.duplicate_slide();
        assert_eq!((e.count(), e.index()), (4, 2));
        e.move_slide(-1);
        assert_eq!(e.index(), 1);
        e.add_slide(None);
        assert_eq!((e.count(), e.index()), (5, 2));
        e.delete_slide();
        e.delete_slide();
        assert_eq!(e.count(), 3);
        for _ in 0..5 {
            e.step(true);
        }
        assert!(!e.is_dirty());
    });
    rt.frame(0.016);
    assert_eq!(deck(&rt).count(), 3);
}

#[test]
fn formatting_applies_to_the_selected_shape() {
    let mut rt = open_deck();
    click(&mut rt, "slides-thumb-1");
    let at = middle_of(&rt, 1);
    press(&mut rt, at, at);
    let was_bold = canvas::has_mark(deck(&rt), &Mark::Bold);
    click(&mut rt, "slides-Bold");
    assert_ne!(canvas::has_mark(deck(&rt), &Mark::Bold), was_bold);
    with(&mut rt.state, |e| e.format(json!({ "size": 33 })));
    rt.frame(0.016);
    assert_eq!(deck(&rt).look().unwrap().0.size, 33.0);
}

#[test]
fn typing_in_a_table_moves_through_its_cells() {
    let mut rt = open_deck();
    click(&mut rt, "slides-thumb-2");
    let table = deck(&rt).shapes().iter().find(|s| s.grid.is_some());
    let r = table.unwrap().rect;
    let at = on_slide(&rt, [r.x + r.w / 4., r.y + r.h * 0.75]);
    double_click(&mut rt, at);
    assert_eq!(deck(&rt).typing.as_ref().unwrap().of.cell, Some((1, 0)));
    type_text(&mut rt, "ern");
    key(&mut rt, Key::Tab, Mods::default());
    assert_eq!(deck(&rt).typing.as_ref().unwrap().of.cell, Some((1, 1)));
    type_text(&mut rt, "2");
    key(&mut rt, Key::Escape, Mods::default());
    let text = saved_text(&mut rt);
    assert!(text.contains("Northern") && text.contains("42"), "{text}");
}

#[test]
fn notes_are_saved_with_their_slide() {
    let mut rt = open_deck();
    click(&mut rt, "slides-thumb-1");
    assert_eq!(deck(&rt).notes.text, "Say hello.");
    click(&mut rt, "slides-notes");
    key(&mut rt, Key::End, Mods::default());
    type_text(&mut rt, " Then wait.");
    assert!(deck(&rt).is_dirty());
    click(&mut rt, "slides-thumb-0");
    assert_eq!(deck(&rt).notes.text, "");
    assert!(saved_text(&mut rt).contains("Say hello. Then wait."));
}

#[test]
fn edits_made_while_a_save_runs_stay_unsaved() {
    let mut rt = open_deck();
    with(&mut rt.state, |e| {
        e.add_shape("rect");
        e.snapshot();
        e.add_shape("ellipse");
        e.accept_saved();
        assert!(e.is_dirty());
        e.step(true);
        assert!(!e.is_dirty());
    });
}

#[test]
fn the_slide_show_skips_hidden_slides_and_ends_after_the_last() {
    let mut rt = open_deck();
    with(&mut rt.state, |e| {
        let op = json!({ "op": "hide_slide", "slide": e.id_at(1).unwrap(), "hidden": true });
        e.edit(Reach::Slide, vec![op]);
        e.go_to(0);
    });
    rt.frame(0.016);
    click(&mut rt, "slides-present");
    assert!(deck(&rt).is_showing());
    rt.frame(0.016);
    key(&mut rt, Key::Right, Mods::default());
    assert_eq!(deck(&rt).index(), 2);
    key(&mut rt, Key::Right, Mods::default());
    assert!(!deck(&rt).is_showing());
}

/// A deck of one blank slide after `operations`.
fn open_with(operations: &[Value]) -> Runtime<AppState> {
    let spec = json!({ "slides": [{ "layout": "blank" }] });
    let (mut deck, _) =
        cowork_office::slides::create(spec.as_object().unwrap(), &Files::default()).unwrap();
    deck.edit(operations, &Files::default()).unwrap();
    open(&deck.save().unwrap())
}

/// Opens the body of the second slide, with the caret at its end.
fn typing_in_a_list() -> Runtime<AppState> {
    let mut rt = open_deck();
    click(&mut rt, "slides-thumb-1");
    let at = middle_of(&rt, 1);
    double_click(&mut rt, at);
    put_caret(&mut rt, usize::MAX, usize::MAX);
    rt
}

fn put_caret(rt: &mut Runtime<AppState>, anchor: usize, focus: usize) {
    with(&mut rt.state, |e| {
        let edit = &mut e.typing.as_mut().unwrap().edit;
        edit.anchor = anchor.min(edit.text.len());
        edit.focus = focus.min(edit.text.len());
    });
}

/// The words being typed in, once they are written into the deck.
fn typed_words(rt: &mut Runtime<AppState>) -> Words {
    with(&mut rt.state, |e| {
        assert!(e.commit_typing(), "{:?}", e.error);
        e.typing.as_ref().unwrap().words.clone()
    })
    .unwrap()
}

#[test]
fn lists_and_levels_change_only_the_paragraph_with_the_caret() {
    let bullets = |rt: &mut Runtime<AppState>| -> Vec<(bool, usize)> {
        let words = typed_words(rt);
        let paragraphs = words.paragraphs.iter();
        paragraphs.map(|p| (p.has_bullet, p.level)).collect()
    };
    let plain = Mods::default();
    for ending in [Key::Enter, Key::Backspace] {
        let mut rt = typing_in_a_list();
        key(&mut rt, Key::Enter, plain);
        key(&mut rt, ending, plain);
        assert_eq!(bullets(&mut rt), [(true, 1), (true, 1), (false, 1)]);
    }
    let mut rt = typing_in_a_list();
    key(&mut rt, Key::Enter, plain);
    key(&mut rt, Key::Tab, plain);
    assert_eq!(bullets(&mut rt), [(true, 1), (true, 1), (true, 2)]);

    let mut rt = typing_in_a_list();
    type_text(&mut rt, "!");
    key(&mut rt, Key::Tab, plain);
    assert_eq!(bullets(&mut rt), [(true, 1), (true, 2)]);
    key(&mut rt, Key::Command('b'), command());
    let words = typed_words(&mut rt);
    assert!(!words.look_at(0..5).bold && words.look_at(6..13).bold);
}

#[test]
fn tab_passes_over_merged_cells() {
    let mut rt = open_with(&[
        json!({ "op": "add_table", "slide": 1, "x": 40, "y": 60, "width": 400, "ref": "t",
            "rows": [["a1", "b1", "c1"], ["a2", "b2", "c2"]] }),
        json!({ "op": "merge_table_cells", "shape": "t", "row": 1, "column": 1, "rows": 1, "columns": 2 }),
    ]);
    let r = deck(&rt).shapes()[0].rect;
    let cell = |rt: &Runtime<AppState>| deck(rt).typing.as_ref().and_then(|t| t.of.cell);
    // The right half of the merged cell is the same cell.
    let at = on_slide(&rt, [r.x + r.w / 2., r.y + r.h / 4.]);
    double_click(&mut rt, at);
    assert_eq!(cell(&rt), Some((0, 0)));
    key(&mut rt, Key::Tab, Mods::default());
    assert_eq!(cell(&rt), Some((0, 2)));
    type_text(&mut rt, " next");
    let back = Mods {
        shift: true,
        ..Default::default()
    };
    key(&mut rt, Key::Tab, back);
    assert_eq!(cell(&rt), Some((0, 0)));
    key(&mut rt, Key::Escape, Mods::default());
    // A letter does not replace the first cell of a table that is only selected.
    assert!(!deck(&rt).selected.is_empty());
    type_text(&mut rt, "x");
    let text = saved_text(&mut rt);
    assert!(
        text.contains("a1") && text.contains("b1") && text.contains("c1 next"),
        "{text}"
    );
}

#[test]
fn text_that_cannot_be_written_stays_open() {
    let mut rt = typing_in_a_list();
    type_text(&mut rt, " more");
    let whole = deck(&rt).now.deck.clone();
    let without = with(&mut rt.state, |e| {
        let op = json!({ "op": "delete_shape", "slide": e.slide, "shape": "3" });
        let mut deck = (*e.now.deck).clone();
        deck.edit(&[op], &Files::default()).unwrap();
        Arc::new(deck)
    });
    with(&mut rt.state, |e| e.now.deck = without.clone().unwrap());
    let is_kept = |rt: &Runtime<AppState>| {
        let e = deck(rt);
        let text = e.typing.as_ref().map(|t| t.edit.text.as_str());
        text == Some("First\nSecond more") && e.error.is_some() && e.is_dirty() && e.index() == 1
    };
    key(&mut rt, Key::Escape, Mods::default());
    assert!(is_kept(&rt));
    with(&mut rt.state, |e| {
        e.go_to(0);
        e.delete_slide();
        e.duplicate_slide();
        e.step(true);
        e.add_shape("rect");
    });
    assert!(is_kept(&rt));
    with(&mut rt.state, |e| e.now.deck = whole.clone());
    key(&mut rt, Key::Escape, Mods::default());
    assert!(deck(&rt).typing.is_none());
    assert!(saved_text(&mut rt).contains("Second more"));
}

#[test]
fn saving_keeps_a_new_text_box_that_has_only_a_line_break() {
    let mut rt = open_deck();
    with(&mut rt.state, |e| {
        e.add_text_box();
        e.typing.as_mut().unwrap().edit.insert("\n");
        e.snapshot();
        assert_eq!(e.typing.as_ref().map(|t| t.edit.text.as_str()), Some("\n"));
    });
}

#[test]
fn undoing_a_deleted_slide_brings_back_what_was_just_typed() {
    let mut rt = typing_in_a_list();
    type_text(&mut rt, " more");
    with(&mut rt.state, DeckEditor::delete_slide);
    assert_eq!(deck(&rt).count(), 2);
    with(&mut rt.state, |e| e.step(true));
    rt.frame(0.016);
    assert!(saved_text(&mut rt).contains("Second more"));

    click(&mut rt, "slides-thumb-1");
    click(&mut rt, "slides-notes");
    key(&mut rt, Key::End, Mods::default());
    type_text(&mut rt, " Then wait.");
    with(&mut rt.state, DeckEditor::delete_slide);
    with(&mut rt.state, |e| e.step(true));
    rt.frame(0.016);
    assert_eq!(deck(&rt).notes.text, "Say hello. Then wait.");
}

/// What a text box should hold: per paragraph its alignment, whether text typed into it while
/// empty is bold, and its letters with whether each is bold.
#[derive(Clone, Debug)]
struct Line {
    align: Align,
    is_bold: bool,
    letters: Vec<(char, bool)>,
}

#[test]
fn random_typing_keeps_every_letter_with_its_look() {
    const LETTERS: [char; 9] = ['a', 'a', 'é', 'ß', '”', '🎉', 'ש', 'ל', ' '];
    let mut rt = open_with(&[
        json!({ "op": "add_text_box", "slide": 1, "x": 40, "y": 60, "width": 400, "text": "a" }),
    ]);
    let at = middle_of(&rt, 0);
    double_click(&mut rt, at);
    // A fixed seed: the same steps in every run.
    let mut seed = 0x2545_f491_u32;
    let mut random = move |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize % below
    };
    let mut lines = vec![Line {
        align: Align::Left,
        is_bold: false,
        letters: vec![('a', false)],
    }];
    for step in 0..400 {
        let spots: Vec<(usize, usize)> = (0..lines.len())
            .flat_map(|l| (0..=lines[l].letters.len()).map(move |i| (l, i)))
            .collect();
        let offset = |(line, at): (usize, usize)| -> usize {
            let before: usize = lines[..line]
                .iter()
                .map(|l| l.letters.iter().map(|(c, _)| c.len_utf8()).sum::<usize>() + 1)
                .sum();
            let own = lines[line].letters[..at].iter();
            before + own.map(|(c, _)| c.len_utf8()).sum::<usize>()
        };
        let (mut from, mut to) = (spots[random(spots.len())], spots[random(spots.len())]);
        let action = random(10);
        if action < 7 {
            to = from;
        } else if to < from {
            std::mem::swap(&mut from, &mut to);
        }
        put_caret(&mut rt, offset(from), offset(to));
        let (line, at) = from;
        let what = match action {
            0..=3 => {
                for at in at..=at + random(3) {
                    let c = LETTERS[random(LETTERS.len())];
                    key(&mut rt, Key::Text(c.to_string()), Mods::default());
                    let own = &mut lines[line];
                    let near = at.checked_sub(1).or((!own.letters.is_empty()).then_some(0));
                    let look = near.map_or(own.is_bold, |i| own.letters[i].1);
                    own.letters.insert(at, (c, look));
                }
                "type"
            }
            4 if lines.len() < 6 => {
                key(&mut rt, Key::Enter, Mods::default());
                let own = &mut lines[line];
                let rest = own.letters.split_off(at);
                let look = own
                    .letters
                    .last()
                    .or(rest.first())
                    .map_or(own.is_bold, |l| l.1);
                let new = Line {
                    is_bold: look,
                    letters: rest,
                    ..own.clone()
                };
                own.is_bold = look;
                lines.insert(line + 1, new);
                "enter"
            }
            4..=6 => {
                key(&mut rt, Key::Backspace, Mods::default());
                if at > 0 {
                    let own = &mut lines[line];
                    own.is_bold = own.letters.remove(at - 1).1;
                } else if line > 0 {
                    let own = lines.remove(line);
                    lines[line - 1].letters.extend(own.letters);
                }
                "backspace"
            }
            7 if from != to => {
                let is_bold = random(2) == 0;
                with(&mut rt.state, |e| e.format(json!({ "bold": is_bold })));
                for (l, own) in lines.iter_mut().enumerate().take(to.0 + 1).skip(line) {
                    let first = if l == line { at } else { 0 };
                    let last = if l == to.0 { to.1 } else { own.letters.len() };
                    for letter in &mut own.letters[first..last] {
                        letter.1 = is_bold;
                    }
                    if own.letters.is_empty() {
                        own.is_bold = is_bold;
                    }
                }
                "bold"
            }
            _ => {
                let (name, align) = [
                    ("left", Align::Left),
                    ("center", Align::Center),
                    ("right", Align::Right),
                ][random(3)];
                with(&mut rt.state, |e| e.format(json!({ "align": name })));
                for own in &mut lines[line..=to.0] {
                    own.align = align;
                }
                "align"
            }
        };
        let words = typed_words(&mut rt);
        let place = format!("step {step}: {what} from {from:?} to {to:?}");
        let text: Vec<String> = lines
            .iter()
            .map(|l| l.letters.iter().map(|(c, _)| *c).collect())
            .collect();
        assert_eq!(words.text, text.join("\n"), "{place}");
        assert_eq!(words.paragraphs.len(), lines.len(), "{place}");
        for (own, paragraph) in lines.iter().zip(&words.paragraphs) {
            assert_eq!(paragraph.align, own.align, "{place}\n{lines:?}");
            let mut start = paragraph.range.start;
            for (c, is_bold) in &own.letters {
                let end = start + c.len_utf8();
                let look = words.look_at(start..end).bold;
                assert_eq!(look, *is_bold, "{place}, {c:?} at {start}\n{lines:?}");
                start = end;
            }
        }
    }
}
