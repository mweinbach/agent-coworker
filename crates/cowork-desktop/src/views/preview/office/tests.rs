use super::*;
use crate::state::WorkspaceRecord;
use rune::{Cx, El, Env, Mods, Runtime};

fn state(name: &str) -> AppState {
    let mut s = AppState {
        scene_mode: true,
        workspaces: vec![WorkspaceRecord::new("ws", "Demo", "/demo", 1)],
        active_workspace_id: Some("ws".into()),
        active_file_preview: Some(FilePreviewState {
            workspace_id: "ws".into(),
            path: format!("/demo/{name}"),
            title: name.into(),
            content: Some("Original".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    s.sync_preview_ui();
    s
}

fn root(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let (kit, t) = crate::theme::build_kit(cx.system_dark(), false, false);
    cx.foreground(t.text_base);
    let Some(p) = s.active_file_preview.as_ref() else {
        return rune::el();
    };
    crate::views::shell::banners::build_inline_file_preview(s, p, &kit, &t, true)
}

fn open_deck() -> Runtime<AppState> {
    let mut s = state("Deck.pptx");
    let spec =
        json!({"slides": [{"layout": "title", "title": "Plan", "subtitle": "For the board"}]});
    let files = Default::default();
    let (deck, _) = cowork_office::slides::create(spec.as_object().unwrap(), &files).unwrap();
    open_sample(&mut s, &deck.save().unwrap());
    let mut rt = Runtime::new(s, root, (1100., 800.), Env::new(false, 1.));
    rt.frame(0.);
    rt.frame(0.016);
    rt
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let [x, y, w, h] = rt
        .presented(key)
        .unwrap_or_else(|| panic!("missing {key}"))
        .0;
    assert!(w > 0. && h > 0., "{key} has no bounds");
    rt.pointer_move(x + w * 0.45, y + h * 0.5);
    rt.pointer_down(x + w * 0.45, y + h * 0.5);
    rt.pointer_up(x + w * 0.45, y + h * 0.5);
    rt.frame(0.016);
}

fn key(rt: &mut Runtime<AppState>, key: Key, command: bool) {
    rt.key(KeyEvent {
        key,
        mods: Mods {
            ctrl: command && !cfg!(target_os = "macos"),
            cmd: command,
            ..Default::default()
        },
    });
    rt.frame(0.016);
}

fn editor(rt: &Runtime<AppState>) -> &OfficeEditor {
    rt.state.preview_ui.office.as_deref().unwrap()
}

fn answer_save(rt: &mut Runtime<AppState>, reply: Value) {
    // The packed file is sent once it is ready.
    rt.update(|s, tx| assert!(poll(s, tx)));
    let id = editor(rt).pending.expect("a save request");
    assert!(
        rt.state
            .handle_office_response("ws", id + 1, SAVE, Err("wrong response"))
    );
    assert_eq!(editor(rt).pending, Some(id));
    rt.update(move |s, _| assert!(s.handle_office_response("ws", id, SAVE, Ok(&reply))));
    rt.frame(0.016);
}

#[test]
fn edit_opens_a_live_markdown_session_without_changing_the_canvas_preference() {
    let mut s = state("notes.md");
    s.feature_flags.insert("canvas".into(), false);
    start(&mut s);
    assert!(s.canvas_document.is_some() && !s.is_canvas_enabled());
    assert!(s.active_file_preview.is_none());
    assert!(s.chat_ui.canvas.source_edit.focused);
}

#[test]
fn closing_a_file_that_is_still_opening_asks_nothing() {
    for (name, kind) in [("Deck.pptx", "slides"), ("Brief.docx", "word")] {
        let mut s = state(name);
        start(&mut s);
        let id = s.preview_ui.office.as_deref().unwrap().pending.unwrap();
        let reply = json!({"ok": true, "kind": kind, "pageCount": 1, "path": format!("/demo/{name}"),
            "version": {"fingerprint": "one", "size": 1, "modifiedAtMs": 1, "changeTimeMs": 1},
            "blocks": [], "file": "bm90IGEgemlw"});
        assert!(s.handle_office_response("ws", id, OPEN, Ok(&reply)));
        let e = s.preview_ui.office.as_deref().unwrap();
        assert!(e.busy() && !s.office_has_edits(), "{name}");
        // A damaged file shows why, and offers another try.
        assert!(finish_opening(&mut s));
        let e = s.preview_ui.office.as_deref().unwrap();
        assert!(e.error.is_some() && e.version.is_none() && !e.busy());
        done(&mut s);
        assert!(s.preview_ui.office.is_none());
    }
}

#[test]
fn a_deck_conflict_keeps_the_edits_and_leaving_waits_for_the_save() {
    let mut rt = open_deck();
    click(&mut rt, "slides-notes");
    key(&mut rt, Key::Text("Say hello.".into()), false);
    assert!(rt.state.has_unsaved_or_busy_work());
    key(&mut rt, Key::Command('s'), true);
    let conflict = json!({"kind": "conflict", "message": "File changed."});
    answer_save(&mut rt, json!({"ok": false, "error": conflict}));
    assert!(editor(&rt).dirty() && editor(&rt).stale);
    rt.update(|s, _| s.dispatch(Action::Shell(ShellAction::CloseFilePreview)));
    rt.frame(0.016);
    // The slide moves down to make room for the question.
    rt.frame(1.);
    click(&mut rt, "office-stay");
    assert!(editor(&rt).dirty() && editor(&rt).leave.is_none());
    click(&mut rt, "file-preview-close");
    click(&mut rt, "office-save-leave");
    let version = json!({"fingerprint": "two", "size": 9, "modifiedAtMs": 2, "changeTimeMs": 2});
    answer_save(
        &mut rt,
        json!({"ok": true, "kind": "slides", "pageCount": 1, "path": "/demo/Deck.pptx",
            "blocks": [], "version": version}),
    );
    assert!(rt.state.active_file_preview.is_none());
}

#[test]
fn an_edited_deck_stays_open_whatever_takes_its_place() {
    let mut rt = open_deck();
    rt.state.active_file_preview.as_mut().unwrap().presentation = Some(Box::new(
        crate::views::preview::PresentationPreviewData::loading(),
    ));
    click(&mut rt, "slides-notes");
    key(&mut rt, Key::Text("Say hello.".into()), false);
    crate::views::preview::tests::try_every_way_out(&mut rt.state, |s| {
        let office = s.preview_ui.office.as_deref();
        office.is_some_and(|e| {
            e.dirty() && Some(&e.path) == s.active_file_preview.as_ref().map(|p| &p.path)
        })
    });
}

#[test]
fn a_deck_changed_by_another_program_waits_for_the_text_box_being_edited() {
    let mut rt = open_deck();
    let spec = json!({"slides": [{"layout": "title", "title": "New plan"}, {"title": "Added"}]});
    let (deck, _) =
        cowork_office::slides::create(spec.as_object().unwrap(), &Default::default()).unwrap();
    let reply = json!({"ok": true, "kind": "slides", "pageCount": 2, "path": "/demo/Deck.pptx",
        "version": {"fingerprint": "two", "size": 1, "modifiedAtMs": 1, "changeTimeMs": 1},
        "blocks": [], "file": BASE64.encode(&deck.save().unwrap())});
    rt.update(|s, _| slides::pose(s, "type"));
    let params = json!({"path": "/demo/Deck.pptx", "kind": "changed"});
    rt.state.apply_workspace_file_changed("ws", &params);
    let id = editor(&rt).looking.expect("a request for the newer file");
    assert!(rt.state.handle_office_response("ws", id, OPEN, Ok(&reply)));
    rt.update(|s, tx| assert!(!renew(s, tx)));
    assert!(editor(&rt).newer.is_some());
    rt.update(|s, _| escape(s));
    rt.update(|s, tx| assert!(renew(s, tx)));
    rt.frame(0.016);
    let e = editor(&rt);
    assert!(!e.dirty() && e.newer.is_none() && e.outcome == "Updated from disk");
    assert_eq!(e.version.as_ref().unwrap().fingerprint, "two");
}
