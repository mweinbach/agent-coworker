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

fn snapshot(version: &str, texts: &[&str]) -> Value {
    let blocks: Vec<_> = texts
        .iter()
        .enumerate()
        .map(|(i, text)| Block {
            id: format!("p0-{i}"),
            label: format!("Text {}", i + 1),
            text: (*text).into(),
            ..Default::default()
        })
        .collect();
    json!({"ok":true,"kind":"slides","pageCount":1,"path":"/demo/Deck.pptx",
        "version":{"fingerprint":version,"size":2154,"modifiedAtMs":1,"changeTimeMs":2},"blocks":blocks})
}

fn open() -> Runtime<AppState> {
    let mut s = state("Deck.pptx");
    start(&mut s);
    let id = s.preview_ui.office.as_ref().unwrap().pending.unwrap();
    let opened = snapshot("one", &["A title", "Some words", "More words"]);
    assert!(s.handle_office_response("ws", id, OPEN, Ok(&opened)));
    let mut rt = Runtime::new(s, root, (565., 700.), Env::new(false, 1.));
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

fn save_and_answer(rt: &mut Runtime<AppState>, reply: &Value) {
    key(rt, Key::Command('s'), true);
    let id = editor(rt).pending.expect("save shortcut");
    assert!(
        rt.state
            .handle_office_response("ws", id + 1, SAVE, Err("wrong response"))
    );
    assert_eq!(editor(rt).pending, Some(id));
    let reply = reply.clone();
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
fn typed_slide_text_is_the_only_patch_and_conflicts_keep_the_draft() {
    let mut rt = open();
    click(&mut rt, "office-field-1");
    key(&mut rt, Key::Text("新".into()), false);
    let e = editor(&rt);
    assert!(e.text(1).contains('新'));
    assert!(rt.state.has_unsaved_or_busy_work());
    let patch = e.patch("/demo".into(), None).unwrap();
    assert_eq!(patch.changes.len(), 1);
    assert_eq!(patch.changes[0].id, "p0-1");
    assert_eq!(patch.expected_file_version.fingerprint, "one");
    save_and_answer(
        &mut rt,
        &json!({"ok":false,"error":{"kind":"conflict","message":"File changed."}}),
    );
    assert!(editor(&rt).dirty() && editor(&rt).stale && editor(&rt).text(1).contains('新'));
    rt.update(|s, _| s.dispatch(Action::Shell(ShellAction::CloseFilePreview)));
    assert!(editor(&rt).leave.is_some());
    rt.frame(0.016);
    click(&mut rt, "office-stay");
    assert!(editor(&rt).dirty());
    click(&mut rt, "file-preview-close");
    click(&mut rt, "office-discard");
    assert!(rt.state.active_file_preview.is_none());
}

#[test]
fn slide_text_keeps_undo_and_redo_after_a_save() {
    let mut rt = open();
    click(&mut rt, "office-field-0");
    key(&mut rt, Key::End, false);
    key(&mut rt, Key::Text("X".into()), false);
    let text = editor(&rt).text(0).to_owned();
    assert!(text.contains('X'));
    save_and_answer(
        &mut rt,
        &snapshot("two", &[&text, "Some words", "More words"]),
    );
    assert!(!editor(&rt).dirty());
    click(&mut rt, "office-Undo");
    assert!(editor(&rt).dirty());
    assert_eq!(editor(&rt).text(0), "A title");
    click(&mut rt, "office-Redo");
    assert!(!editor(&rt).dirty());
}
