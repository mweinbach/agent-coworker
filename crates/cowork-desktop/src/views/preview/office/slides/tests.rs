use super::super::{open_sample, push_overlays};
use super::*;
use crate::state::{FilePreviewState, WorkspaceRecord};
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
    open_sample(&mut s, &sample());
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
    let file = office.deck.as_deref_mut().unwrap().encode().unwrap();
    let bytes = BASE64.decode(file.as_bytes()).unwrap();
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
        super::super::poll(&mut rt.state);
        if is_new(&rt) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(is_new(&rt));
    std::thread::sleep(std::time::Duration::from_millis(200));
    super::super::poll(&mut rt.state);
    assert!(!super::super::poll(&mut rt.state));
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
        e.encode().unwrap();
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
    assert!(deck(&rt).is_showing);
    rt.frame(0.016);
    key(&mut rt, Key::Right, Mods::default());
    assert_eq!(deck(&rt).index(), 2);
    key(&mut rt, Key::Right, Mods::default());
    assert!(!deck(&rt).is_showing);
}
