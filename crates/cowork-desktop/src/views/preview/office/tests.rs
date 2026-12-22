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
    let spec =
        json!({"slides": [{"layout": "title", "title": "Plan", "subtitle": "For the board"}]});
    let files = Default::default();
    let (deck, _) = cowork_office::slides::create(spec.as_object().unwrap(), &files).unwrap();
    open_file_named("Deck.pptx", &deck.save().unwrap())
}

fn open_file_named(name: &str, bytes: &[u8]) -> Runtime<AppState> {
    let mut s = state(name);
    open_sample(&mut s, bytes);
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

#[test]
fn an_old_presentation_is_edited_and_saved_next_to_the_original() {
    let old = include_bytes!("../../../../../cowork-office/tests/fixtures/deck.ppt");
    let mut rt = open_file_named("Board.PPT", old);
    assert!(rt.presented("office-old").is_some());
    let label = rt.presented("office-save").expect("a save button");
    assert!(label.0[2] > 0.);
    // What it says is read once, and gives its room to the slide.
    click(&mut rt, "office-old-close");
    rt.frame(1.);
    assert!(rt.presented("office-old").is_none());

    click(&mut rt, "slides-notes");
    key(&mut rt, Key::Text("Say hello.".into()), false);
    assert!(editor(&rt).dirty());
    key(&mut rt, Key::Command('s'), true);
    rt.update(|s, tx| assert!(poll(s, tx)));
    let sent = sent_save(&rt.state);
    assert_eq!(sent["path"], "/demo/Board.PPT");
    assert_eq!(sent["saveAs"], "/demo/Board.pptx");
    let file = BASE64
        .decode(sent["file"].as_str().unwrap().as_bytes())
        .unwrap();
    assert!(!cowork_office::slides::is_old(&file) && Deck::open(&file).is_ok());

    // Another file has that name already. It stays, and nobody has to think of a name.
    let id = editor(&rt).pending.unwrap();
    let taken =
        json!({"ok": false, "error": {"kind": "conflict", "message": "That file already exists."}});
    rt.update(move |s, _| assert!(s.handle_office_response("ws", id, SAVE, Ok(&taken))));
    rt.frame(0.016);
    let e = editor(&rt);
    assert!(e.dirty() && !e.stale && e.error.is_none() && e.old.is_some());
    rt.update(|s, tx| assert!(poll(s, tx)));
    assert_eq!(sent_save(&rt.state)["saveAs"], "/demo/Board 2.pptx");

    // A name that someone chose is not changed for them.
    let id = editor(&rt).pending.unwrap();
    let failed = json!({"ok": false, "error": {"kind": "write_error", "message": "Full."}});
    rt.update(move |s, _| assert!(s.handle_office_response("ws", id, SAVE, Ok(&failed))));
    rt.update(|s, _| save(s, Some("/demo/Mine.pptx".into())));
    let taken = json!({"ok": false, "error": {"kind": "conflict", "message": "It exists."}});
    answer_save(&mut rt, taken);
    let e = editor(&rt);
    assert!(e.error.as_deref() == Some("It exists.") && !e.stale && e.dirty() && !e.busy());

    key(&mut rt, Key::Command('s'), true);
    let version = json!({"fingerprint": "two", "size": 9, "modifiedAtMs": 2, "changeTimeMs": 2});
    answer_save(
        &mut rt,
        json!({"ok": true, "kind": "slides", "pageCount": 3, "path": "/demo/Board.pptx",
            "blocks": [], "version": version}),
    );
    let e = editor(&rt);
    assert!(!e.dirty() && e.old.is_none() && e.path == "/demo/Board.pptx");
    assert_eq!(
        rt.state.active_file_preview.as_ref().unwrap().title,
        "Board.pptx"
    );
    // From now on it is saved like any other.
    key(&mut rt, Key::Text(" Bye.".into()), false);
    key(&mut rt, Key::Command('s'), true);
    rt.update(|s, tx| assert!(poll(s, tx)));
    assert!(
        sent_save(&rt.state)
            .get("saveAs")
            .is_none_or(Value::is_null)
    );
}

/// The last request to save a file.
fn sent_save(s: &AppState) -> Value {
    let last = s.services.emitted_ws_commands.last();
    match last {
        Some(crate::ws::WsCommand::SendRequest { method, params, .. }) if method == SAVE => {
            params.clone()
        }
        other => panic!("expected a request to save, got {other:?}"),
    }
}

#[test]
fn new_files_for_old_ones_never_get_the_old_name() {
    for (path, number, new) in [
        ("/a/Show.pps", 1, "/a/Show.ppsx"),
        ("C:\\a.b\\Plan.POT", 1, "C:\\a.b\\Plan.potx"),
        ("/a.b/Plan", 1, "/a.b/Plan converted.pptx"),
        ("/a/Plan.pptx", 2, "/a/Plan converted 2.pptx"),
        ("/a/Plan.DOC", 1, "/a/Plan.docx"),
        ("/a/v1.2.odt", 3, "/a/v1.2 3.docx"),
    ] {
        assert_eq!(older::new_path(path, number), new);
    }
}
