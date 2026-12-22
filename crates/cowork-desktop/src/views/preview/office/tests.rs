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

fn open(count: usize) -> Runtime<AppState> {
    let mut s = state("Brief.docx");
    start(&mut s);
    let id = s.preview_ui.office.as_ref().unwrap().pending.unwrap();
    let blocks: Vec<_> = (0..count)
        .map(|i| Block {
            id: format!("w0-{i}"),
            label: format!("Paragraph {}", i + 1),
            text: format!("Paragraph {i} for a quarterly review."),
            ..Default::default()
        })
        .collect();
    let snapshot = json!({"ok":true,"kind":"word","pageCount":1,"path":"/demo/Brief.docx",
        "version":{"fingerprint":"source-revision","size":2154,"modifiedAtMs":1,"changeTimeMs":2},"blocks":blocks});
    assert!(s.handle_office_response("ws", id, OPEN, Ok(&snapshot)));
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
fn typed_paragraph_is_the_only_patch_and_conflicts_keep_the_draft() {
    let mut rt = open(4);
    click(&mut rt, "office-field-1");
    key(&mut rt, Key::Text("新".into()), false);
    let e = editor(&rt);
    assert!(e.text(1).contains('新'));
    assert!(rt.state.has_unsaved_or_busy_work());
    let patch = e.patch("/demo".into(), None).unwrap();
    assert_eq!(patch.changes.len(), 1);
    assert_eq!(patch.changes[0].id, "w0-1");
    assert_eq!(patch.expected_file_version.fingerprint, "source-revision");
    key(&mut rt, Key::Enter, false);
    assert!(editor(&rt).text(1).contains('\n'));
    key(&mut rt, Key::Command('s'), true);
    let id = editor(&rt).pending.expect("save shortcut");
    assert!(
        rt.state
            .handle_office_response("ws", id + 1, SAVE, Err("wrong response"))
    );
    assert_eq!(editor(&rt).pending, Some(id));
    assert!(rt.state.handle_office_response(
        "ws",
        id,
        SAVE,
        Ok(&json!({"ok":false,"error":{"kind":"conflict","message":"File changed."}}))
    ));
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
fn selected_text_formats_and_undo_restores_the_saved_state() {
    let mut rt = open(3);
    click(&mut rt, "office-field-0");
    key(&mut rt, Key::Command('a'), true);
    click(&mut rt, "office-Bold");
    let e = editor(&rt);
    assert!(e.dirty());
    assert_eq!(
        e.patch("/demo".into(), None).unwrap().changes[0].bold,
        Some(true)
    );
    click(&mut rt, "office-Undo");
    assert!(!editor(&rt).dirty());
    click(&mut rt, "office-Redo");
    assert!(editor(&rt).dirty());
}

#[test]
fn long_document_builds_only_visible_rows_and_keeps_typing_local() {
    let mut rt = open(1000);
    assert!(rt.presented("office-field-999").is_none());
    click(&mut rt, "office-field-1");
    let mut samples = Vec::new();
    for _ in 0..40 {
        let start = std::time::Instant::now();
        key(&mut rt, Key::Text("a".into()), false);
        samples.push(start.elapsed().as_secs_f64() * 1000.);
    }
    samples.sort_by(f64::total_cmp);
    let e = editor(&rt);
    assert!(e.text(1).contains(&"a".repeat(40)));
    assert_eq!(e.changed.len(), 1);
    assert!(e.fields.len() < 50);
    assert!(e.pending.is_none());
    eprintln!(
        "Word 1000 paragraphs, 40 keystrokes + frames: median {:.2} ms, p95 {:.2} ms",
        samples[19], samples[37]
    );
}

#[test]
fn saving_keeps_undo_and_redo_relative_to_the_new_revision() {
    let mut rt = open(3);
    click(&mut rt, "office-field-0");
    key(&mut rt, Key::Text("X".into()), false);
    let e = rt.state.preview_ui.office.as_deref_mut().unwrap();
    let mut blocks = e.blocks.clone();
    blocks[0].text = e.text(0).to_owned();
    e.apply(
        OfficeSnapshot {
            file: None,
            ok: true,
            path: e.path.clone(),
            version: e.version.clone().unwrap(),
            content: cowork_protocol::office::OfficeContent {
                kind: "word".into(),
                page_count: 1,
                blocks,
            },
        },
        true,
    );
    rt.frame(0.016);
    assert!(!editor(&rt).dirty());
    click(&mut rt, "office-Undo");
    assert!(editor(&rt).dirty());
    assert_eq!(editor(&rt).text(0), "Paragraph 0 for a quarterly review.");
    click(&mut rt, "office-Redo");
    assert!(!editor(&rt).dirty());
}

#[test]
fn saving_a_paragraph_break_restores_the_caret_in_the_new_paragraph() {
    let mut rt = open(1);
    click(&mut rt, "office-field-0");
    key(&mut rt, Key::End, false);
    key(&mut rt, Key::Enter, false);
    key(&mut rt, Key::Text("新".into()), false);
    let e = rt.state.preview_ui.office.as_deref_mut().unwrap();
    assert!(e.text(0).ends_with("\n新"));
    let mut blocks = e.blocks.clone();
    blocks.push(Block {
        id: "w0-1".into(),
        text: "新".into(),
        ..Default::default()
    });
    e.apply(
        OfficeSnapshot {
            file: None,
            ok: true,
            path: e.path.clone(),
            version: e.version.clone().unwrap(),
            content: cowork_protocol::office::OfficeContent {
                kind: "word".into(),
                page_count: 1,
                blocks,
            },
        },
        true,
    );
    assert_eq!(e.selected, 1);
    assert_eq!(e.field(1).focus, "新".len());
    assert!(!e.dirty());
}
