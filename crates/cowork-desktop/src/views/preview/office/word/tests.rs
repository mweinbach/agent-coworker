//! The Word editor as someone uses it: with the pointer, the keyboard, and the toolbar.

use cowork_office::docs::Docx;
use cowork_office::docs::create::{NewDocument, create};
use cowork_office::docs::edit::EditOptions;
use cowork_office::docs::session::{Motion, Side};
use rune::{ClipboardContent, Cx, El, Env, Ime, Key, KeyEvent, Mods, Runtime, clipboard};
use serde_json::{Value, json};

use super::*;
use crate::state::{FilePreviewState, PreviewImage, WorkspaceRecord};
use crate::views::preview::office::{BASE64, OPEN, OfficeEditor, SAVE, poll, save, start};
use crate::ws::WsCommand;

const SIZE: (f32, f32) = (640., 760.);

fn docx(markdown: &str) -> Vec<u8> {
    let spec = NewDocument {
        markdown: Some(markdown.into()),
        ..Default::default()
    };
    create(&spec, EditOptions::default()).unwrap().bytes
}

fn state() -> AppState {
    let mut s = AppState {
        scene_mode: true,
        workspaces: vec![WorkspaceRecord::new("ws", "Demo", "/demo", 1)],
        active_workspace_id: Some("ws".into()),
        active_file_preview: Some(FilePreviewState {
            workspace_id: "ws".into(),
            path: "/demo/Brief.docx".into(),
            title: "Brief.docx".into(),
            is_binary: true,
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
    let mut layer = Vec::new();
    push_overlays(s, &kit, &t, &mut layer);
    let pane = crate::views::shell::banners::build_inline_file_preview(s, p, &kit, &t, true);
    rune_kit::root(pane, layer)
}

fn reply(version: &str, file: Option<&[u8]>) -> Value {
    let mut reply = json!({"ok": true, "kind": "word", "pageCount": 1, "path": "/demo/Brief.docx",
        "version": {"fingerprint": version, "size": 1, "modifiedAtMs": 1, "changeTimeMs": 2}, "blocks": []});
    if let Some(file) = file {
        reply["file"] = BASE64.encode(file).into();
    }
    reply
}

fn answer(rt: &mut Runtime<AppState>, method: &str, reply: &Value) {
    let id = editor(rt).pending.expect("a request");
    assert!(rt.state.handle_office_response("ws", id, method, Ok(reply)));
    settle(rt);
}

/// Takes in finished work and draws until the layout has settled.
fn settle(rt: &mut Runtime<AppState>) {
    for _ in 0..4 {
        rt.update(|s, tx| {
            poll(s, tx);
        });
        rt.frame(0.016);
    }
}

fn open(markdown: &str) -> Runtime<AppState> {
    open_file(&docx(markdown))
}

fn open_file(bytes: &[u8]) -> Runtime<AppState> {
    let mut s = state();
    start(&mut s);
    let mut rt = Runtime::new(s, root, SIZE, Env::new(false, 1.));
    rt.use_clipboard(&clipboard::memory());
    rt.frame(0.);
    answer(&mut rt, OPEN, &reply("one", Some(bytes)));
    assert!(word(&rt).focused, "the pages take the keyboard at once");
    rt
}

fn editor(rt: &Runtime<AppState>) -> &OfficeEditor {
    rt.state
        .preview_ui
        .office
        .as_deref()
        .expect("an open editor")
}

fn word(rt: &Runtime<AppState>) -> &Word {
    editor(rt).word.as_deref().expect("an open document")
}

/// Where the first of these words are on screen: their left edge, right edge, and middle height.
fn find(rt: &Runtime<AppState>, slot: Slot, words: &str) -> [f32; 3] {
    let word = slot.get(&rt.state).unwrap();
    let found = word.session.matches(words);
    let spot = word
        .session
        .match_rects(found.first().unwrap_or_else(|| panic!("no {words}")))[0];
    let key = slot.key(&format!("page-{}", spot.page));
    let [x, y, ..] = rt.presented(&key).unwrap_or_else(|| panic!("no {key}")).0;
    let scale = word.view.scale(word.session.pages());
    let r = spot.rect;
    [
        x + r.x * scale,
        x + (r.x + r.w) * scale,
        y + (r.y + r.h / 2.) * scale,
    ]
}

fn press(rt: &mut Runtime<AppState>, x: f32, y: f32) {
    // Far enough apart that two presses are not a double click.
    rt.frame(1.);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let [x, y, w, h] = rt
        .presented(key)
        .unwrap_or_else(|| panic!("missing {key}"))
        .0;
    press(rt, x + w / 2., y + h / 2.);
}

fn chord(rt: &mut Runtime<AppState>, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    settle(rt);
}

fn key(rt: &mut Runtime<AppState>, key: Key) {
    chord(rt, key, Mods::default());
}

fn command(rt: &mut Runtime<AppState>, c: char) {
    let mods = Mods {
        cmd: true,
        ctrl: !cfg!(target_os = "macos"),
        ..Default::default()
    };
    chord(rt, Key::Command(c), mods);
}

fn write(rt: &mut Runtime<AppState>, words: &str) {
    for c in words.chars() {
        key(rt, Key::Text(c.to_string()));
    }
}

#[test]
fn typing_in_the_page_splits_and_joins_paragraphs() {
    let mut rt = open("The first line.\n\nThe second line.");
    let [_, right, y] = find(&rt, Slot::Editor, "first");
    press(&mut rt, right, y);
    write(&mut rt, " new");
    assert_eq!(word(&rt).session.paragraph(), "The first new line.");
    key(&mut rt, Key::Enter);
    assert_eq!(word(&rt).session.paragraph(), " line.");
    write(&mut rt, "X");
    key(&mut rt, Key::Backspace);
    key(&mut rt, Key::Backspace);
    assert_eq!(word(&rt).session.paragraph(), "The first new line.");
    assert!(rt.state.has_unsaved_or_busy_work());
}

#[test]
fn the_toolbar_formats_the_selection_and_leaves_the_keyboard_in_the_page() {
    let mut rt = open("One bold word.");
    let [left, right, y] = find(&rt, Slot::Editor, "bold");
    let middle = (left + right) / 2.;
    rt.pointer_move(middle, y);
    for _ in 0..2 {
        rt.pointer_down(middle, y);
        rt.pointer_up(middle, y);
    }
    settle(&mut rt);
    assert_eq!(word(&rt).session.selected_text(), "bold");
    click(&mut rt, "office-Bold");
    assert!(word(&rt).session.look().bold);
    click(&mut rt, "office-Undo");
    assert!(!word(&rt).session.look().bold && !editor(&rt).dirty());
    click(&mut rt, "office-Redo");
    assert!(word(&rt).session.look().bold && editor(&rt).dirty());
    write(&mut rt, "big");
    assert_eq!(word(&rt).session.paragraph(), "One big word.");
}

#[test]
fn menus_set_a_style_and_add_a_table() {
    let mut rt = open("A title\n\nSome words.");
    press_words(&mut rt, "title");
    click(&mut rt, "office-style");
    click(&mut rt, "office-style-heading 2");
    assert!(word(&rt).menu.is_none());
    assert_eq!(word(&rt).session.look().style, "heading 2");
    click(&mut rt, "office-insert");
    click(&mut rt, "office-insert-table");
    click(&mut rt, "table-1-2");
    let table = word(&rt)
        .session
        .table()
        .expect("the caret is in the new table");
    assert_eq!((table.row, table.column), (0, 0));
    write(&mut rt, "a");
    key(&mut rt, Key::Tab);
    write(&mut rt, "b");
    assert_eq!(word(&rt).session.table().unwrap().column, 1);
}

fn press_words(rt: &mut Runtime<AppState>, words: &str) {
    let [left, right, y] = find(rt, Slot::Editor, words);
    press(rt, (left + right) / 2., y);
}

#[test]
fn a_drag_selects_and_cut_and_paste_move_the_words() {
    let mut rt = open("Take **these** words away.\n\nPut them here:");
    let [left, _, y] = find(&rt, Slot::Editor, "these");
    let [_, right, _] = find(&rt, Slot::Editor, "words ");
    rt.pointer_move(left, y);
    rt.pointer_down(left, y);
    rt.pointer_move(left + 20., y);
    rt.pointer_move(right, y);
    rt.pointer_up(right, y);
    settle(&mut rt);
    assert_eq!(word(&rt).session.selected_text(), "these words ");
    command(&mut rt, 'x');
    assert!(word(&rt).text().contains("Take away."));
    let [_, right, y] = find(&rt, Slot::Editor, "here:");
    press(&mut rt, right + 30., y);
    command(&mut rt, 'v');
    assert_eq!(word(&rt).session.paragraph(), "Put them here:these words ");
    press_words(&mut rt, "here:these");
    chord(
        &mut rt,
        Key::Right,
        Mods {
            alt: cfg!(target_os = "macos"),
            ctrl: !cfg!(target_os = "macos"),
            ..Default::default()
        },
    );
    assert!(
        word(&rt).session.look().bold,
        "the pasted word is still bold"
    );
}

#[test]
fn find_steps_through_matches_and_replaces_them() {
    let mut rt = open("A cat, a cat, and one more cat.");
    command(&mut rt, 'f');
    write(&mut rt, "cat");
    let find = word(&rt).find.as_ref().unwrap();
    assert_eq!((find.query.text.as_str(), find.found.len()), ("cat", 3));
    key(&mut rt, Key::Enter);
    key(&mut rt, Key::Enter);
    assert_eq!(word(&rt).session.selected_text(), "cat");
    assert_eq!(word(&rt).find.as_ref().unwrap().at, 1);
    click(&mut rt, "office-replace-with");
    write(&mut rt, "dog");
    click(&mut rt, "office-replace");
    assert!(word(&rt).text().contains("A cat, a dog, and one more cat."));
    click(&mut rt, "office-replace-all");
    assert!(word(&rt).text().contains("A dog, a dog, and one more dog."));
    key(&mut rt, Key::Escape);
    assert!(word(&rt).find.is_none() && word(&rt).focused);
    assert!(editor(&rt).leave.is_none(), "Escape only closes the search");
}

#[test]
fn a_comment_is_written_beside_the_page() {
    let mut rt = open("Please check this number.");
    let [left, right, y] = find(&rt, Slot::Editor, "number");
    rt.pointer_move((left + right) / 2., y);
    for _ in 0..2 {
        rt.pointer_down((left + right) / 2., y);
        rt.pointer_up((left + right) / 2., y);
    }
    settle(&mut rt);
    rt.update(|s, _| Slot::Editor.get_mut(s).unwrap().comments = Some(true));
    settle(&mut rt);
    click(&mut rt, "office-add-comment");
    settle(&mut rt);
    write(&mut rt, "Is it right?");
    click(&mut rt, "office-comment-put");
    let comments = word(&rt).session.comments();
    assert_eq!(comments.len(), 1);
    assert_eq!(comments[0].text, "Is it right?");
    assert!(word(&rt).draft.is_none());
    assert!(
        rt.presented(&format!("office-comment-{}", comments[0].id))
            .is_some()
    );
}

#[test]
fn a_tracked_change_is_accepted_or_rejected_beside_the_page() {
    let mut rt = open("Pay one or two coins.");
    rt.update(|s, tx| {
        edit(s, tx, |doc| {
            doc.set_tracking(true)?;
            for (old, new) in [("one", "1"), ("two", "2")] {
                let found = doc.matches(old)[0].clone();
                doc.replace(&found, new)?;
            }
            Ok(())
        });
    });
    settle(&mut rt);
    let first = word(&rt).changes[0].id.clone();
    let card = format!("office-change-{first}");
    assert!(
        rt.presented(&card).is_none(),
        "the panel does not open while typing"
    );
    click(&mut rt, "office-comments-toggle");
    settle(&mut rt);
    assert!(rt.presented(&card).is_some());
    click(&mut rt, &format!("office-reject-{first}"));
    settle(&mut rt);
    let second = word(&rt).changes[0].id.clone();
    assert_ne!(first, second);
    click(&mut rt, &format!("office-accept-{second}"));
    settle(&mut rt);
    assert!(word(&rt).changes.is_empty());
    let shown = word(&rt).text();
    assert!(
        shown.contains("one") && shown.contains('2') && !shown.contains("two"),
        "{shown}"
    );
}

#[test]
fn an_input_method_shows_its_draft_and_commits_it() {
    let mut rt = open("Hello.");
    press_words(&mut rt, "Hello");
    rt.update(|s, tx| assert!(on_ime(s, &Ime::Preedit("に".into(), None, Vec::new()), tx)));
    settle(&mut rt);
    assert_eq!(word(&rt).composing.as_deref(), Some("に"));
    assert!(!editor(&rt).dirty());
    rt.update(|s, tx| assert!(on_ime(s, &Ime::Commit("日本".into()), tx)));
    settle(&mut rt);
    assert!(word(&rt).composing.is_none() && word(&rt).text().contains("日本"));
}

#[test]
fn typing_goes_on_during_a_save() {
    let mut rt = open("Words.");
    write(&mut rt, "a");
    command(&mut rt, 's');
    write(&mut rt, "b");
    answer(&mut rt, SAVE, &reply("two", None));
    assert!(editor(&rt).dirty(), "b is not saved yet");
    assert_eq!(editor(&rt).version.as_ref().unwrap().fingerprint, "two");
    assert!(word(&rt).text().contains("abWords."));
    command(&mut rt, 's');
    answer(&mut rt, SAVE, &reply("three", None));
    assert!(!editor(&rt).dirty() && editor(&rt).outcome == "Saved");
    click(&mut rt, "office-Undo");
    assert!(editor(&rt).dirty(), "the file still has what was undone");
    click(&mut rt, "office-Redo");
    assert!(!editor(&rt).dirty());
}

/// Where the last save was sent to.
fn save_as(rt: &mut Runtime<AppState>) -> Option<String> {
    let sent = rt.state.services.emitted_ws_commands.pop();
    let Some(WsCommand::SendRequest { method, params, .. }) = sent else {
        panic!("no request");
    };
    assert_eq!(
        (method.as_str(), &params["path"]),
        (SAVE, &json!("/demo/Plan.rtf"))
    );
    params["saveAs"].as_str().map(Into::into)
}

#[test]
fn an_older_file_is_edited_and_saved_as_a_docx_next_to_it() {
    let source = br"{\rtf1{\b Budget} for March{\pict\wmetafile8 00}\par}";
    let mut s = state();
    let open = s.active_file_preview.as_mut().unwrap();
    open.path = "/demo/Plan.rtf".into();
    open.title = "Plan.rtf".into();
    let pages = WordPreview::open_converted(source).unwrap().unwrap();
    open.image = Some(PreviewImage::Word(pages));
    s.sync_preview_ui();
    let mut rt = Runtime::new(s, root, SIZE, Env::new(false, 1.));
    rt.frame(0.);
    rt.frame(0.016);
    click(&mut rt, "file-preview-edit");
    let mut opened = reply("one", Some(source));
    opened["path"] = "/demo/Plan.rtf".into();
    answer(&mut rt, OPEN, &opened);
    let says = |rt: &Runtime<AppState>, words: &str| {
        let mut all = rt.elements().into_iter().filter_map(|e| e.text);
        all.any(|t| t.contains(words))
    };
    for words in ["Plan.docx", "stays as it is", "1 picture is left out"] {
        assert!(says(&rt, words), "{words}");
    }

    write(&mut rt, "New ");
    command(&mut rt, 's');
    assert_eq!(save_as(&mut rt).as_deref(), Some("/demo/Plan.docx"));
    // Another file has that name already. It stays, and nobody has to think of a name.
    let taken = json!({"ok": false, "error": {"kind": "conflict", "message": "It exists."}});
    answer(&mut rt, SAVE, &taken);
    assert_eq!(save_as(&mut rt).as_deref(), Some("/demo/Plan 2.docx"));
    assert!(editor(&rt).error.is_none() && editor(&rt).dirty());
    let mut saved = reply("two", None);
    saved["path"] = "/demo/Plan 2.docx".into();
    answer(&mut rt, SAVE, &saved);
    let e = editor(&rt);
    assert!(!e.dirty() && e.path == "/demo/Plan 2.docx" && e.old.is_none());
    assert_eq!(e.outcome, "Saved");
    let open = rt.state.active_file_preview.as_ref().unwrap();
    assert_eq!(
        (open.path.as_str(), open.title.as_str()),
        ("/demo/Plan 2.docx", "Plan 2.docx")
    );
    // The words fade away.
    rt.frame(1.);
    rt.frame(1.);
    assert!(!says(&rt, "stays as it is"));

    // From now on it is a file like any other.
    rt.state.services.emitted_ws_commands.clear();
    write(&mut rt, "more ");
    command(&mut rt, 's');
    let sent = rt.state.services.emitted_ws_commands.pop();
    let Some(WsCommand::SendRequest { params, .. }) = sent else {
        panic!("no request");
    };
    assert_eq!(params["path"], "/demo/Plan 2.docx");
    assert!(params["saveAs"].is_null());
}

#[test]
fn a_file_saved_under_a_new_name_keeps_the_width_of_the_main_area() {
    use crate::views::shell::side_tabs;
    let source = br"{\rtf1 Budget for March\par}";
    let mut s = state();
    s.onboarding.completed = true;
    s.shell_ui.viewport_width = 1280.;
    let open = s.active_file_preview.as_mut().unwrap();
    open.path = "/demo/Plan.rtf".into();
    open.title = "Plan.rtf".into();
    let pages = WordPreview::open_converted(source).unwrap().unwrap();
    open.image = Some(PreviewImage::Word(pages));
    let open = open.clone();
    let place = ("ws".to_owned(), open.path.clone());
    s.shell_ui.open_file_previews.insert(place, open);
    side_tabs::open_file_tab(&mut s, "/demo/Plan.rtf".into(), "Plan.rtf".into());
    s.shell_ui.preview_maximized = true;
    s.sync_preview_ui();
    let shell = |s: &AppState, cx: &mut Cx<AppState>| {
        let (kit, t) = crate::theme::build_kit(false, false, false);
        crate::views::shell::view(s, cx, &kit, &t)
    };
    let mut rt = Runtime::new(s, shell, (1280., 820.), Env::new(false, 1.));
    rt.frame(0.);
    rt.frame(0.016);
    click(&mut rt, "file-preview-edit");
    let mut opened = reply("one", Some(source));
    opened["path"] = "/demo/Plan.rtf".into();
    answer(&mut rt, OPEN, &opened);
    let before = rt.presented("office-page-0").unwrap().0[2];

    write(&mut rt, "New ");
    command(&mut rt, 's');
    assert_eq!(save_as(&mut rt).as_deref(), Some("/demo/Plan.docx"));
    let mut saved = reply("two", None);
    saved["path"] = "/demo/Plan.docx".into();
    answer(&mut rt, SAVE, &saved);
    let is_shown_once = |rt: &Runtime<AppState>| {
        let all = rt.elements().into_iter();
        all.filter(|e| e.key.as_deref() == Some("office-pane"))
            .count()
            == 1
    };
    assert!(is_shown_once(&rt));
    rt.frame(1.);
    assert_eq!(rt.presented("office-page-0").unwrap().0[2], before);
    let active = side_tabs::effective_side_tabs(&rt.state).1.unwrap();
    assert!(side_tabs::is_open_file(&rt.state, &active));
}

#[test]
fn an_older_file_with_macros_becomes_a_docm_or_leaves_them_out() {
    let source = include_bytes!("../../../../../../cowork-office/tests/fixtures/macros.doc");
    for (answer_key, path) in [
        ("office-macros-keep", "/demo/Plan.docm"),
        ("office-macros-drop", "/demo/Plan.docx"),
    ] {
        let mut s = state();
        let open = s.active_file_preview.as_mut().unwrap();
        open.path = "/demo/Plan.doc".into();
        open.title = "Plan.doc".into();
        let pages = WordPreview::open_converted(source).unwrap().unwrap();
        open.image = Some(PreviewImage::Word(pages));
        s.sync_preview_ui();
        let mut rt = Runtime::new(s, root, SIZE, Env::new(false, 1.));
        rt.frame(0.);
        rt.frame(0.016);
        click(&mut rt, "file-preview-edit");
        let mut opened = reply("one", Some(source));
        opened["path"] = "/demo/Plan.doc".into();
        answer(&mut rt, OPEN, &opened);
        write(&mut rt, "New ");
        command(&mut rt, 's');
        rt.frame(1.);
        click(&mut rt, answer_key);
        settle(&mut rt);
        let sent = rt.state.services.emitted_ws_commands.pop();
        let Some(WsCommand::SendRequest { params, .. }) = sent else {
            panic!("no request");
        };
        assert_eq!(params["saveAs"], path);
        let file = BASE64.decode(params["file"].as_str().unwrap().as_bytes());
        let saved = Docx::open(&file.unwrap()).unwrap();
        assert_eq!(saved.has_macros(), path.ends_with('m'));
    }
}

#[test]
fn a_conflict_keeps_the_edits_and_leaving_asks_first() {
    let mut rt = open("Words.");
    write(&mut rt, "new ");
    command(&mut rt, 's');
    let id = editor(&rt).pending.expect("a save");
    assert!(
        rt.state
            .handle_office_response("ws", id + 1, SAVE, Err("another request"))
    );
    assert_eq!(editor(&rt).pending, Some(id));
    answer(
        &mut rt,
        SAVE,
        &json!({"ok": false, "error": {"kind": "conflict", "message": "File changed."}}),
    );
    assert!(editor(&rt).dirty() && editor(&rt).stale);
    assert!(word(&rt).text().contains("new Words."));
    click(&mut rt, "file-preview-close");
    assert!(editor(&rt).leave.is_some());
    click(&mut rt, "office-stay");
    assert!(editor(&rt).leave.is_none() && editor(&rt).dirty());
    click(&mut rt, "file-preview-close");
    click(&mut rt, "office-discard");
    assert!(rt.state.active_file_preview.is_none());
}

#[test]
fn a_conflict_offers_a_copy_that_keeps_the_edits() {
    let mut rt = open("Words.");
    write(&mut rt, "new ");
    command(&mut rt, 's');
    let conflict = json!({"kind": "conflict", "message": "File changed."});
    answer(&mut rt, SAVE, &json!({"ok": false, "error": conflict}));
    assert!(rt.presented("office-save-copy").is_some());
    rt.update(|s, _| save(s, Some("/demo/Copy.docx".into())));
    settle(&mut rt);
    let mut copied = reply("two", None);
    copied["path"] = "/demo/Copy.docx".into();
    answer(&mut rt, SAVE, &copied);
    let e = editor(&rt);
    assert!(!e.dirty() && !e.stale && e.error.is_none());
    assert_eq!(e.path, "/demo/Copy.docx");
    assert!(word(&rt).text().contains("new Words."));
}

#[test]
fn arrows_follow_the_direction_of_the_paragraph() {
    let bytes = docx("\u{5e9}\u{5dc}\u{5d5}\u{5dd}");
    let mut file = Docx::open(&bytes).unwrap();
    let part = "word/document.xml";
    let xml = String::from_utf8(file.package.read(part).unwrap().to_vec()).unwrap();
    let at = xml.find("<w:r>").unwrap();
    let xml = format!("{}<w:pPr><w:bidi/></w:pPr>{}", &xml[..at], &xml[at..]);
    file.package.put(part, xml.into_bytes());
    let mut rt = open_file(&file.package.save().unwrap());
    let x = |rt: &Runtime<AppState>| word(rt).session.caret().unwrap().rect.x;
    let start = x(&rt);
    key(&mut rt, Key::Left);
    let left = x(&rt);
    assert!(left < start, "{left} is left of {start}");
    key(&mut rt, Key::Right);
    assert_eq!(x(&rt), start);
}

#[test]
fn a_file_that_is_not_a_document_says_so() {
    let mut s = state();
    start(&mut s);
    let mut rt = Runtime::new(s, root, SIZE, Env::new(false, 1.));
    rt.frame(0.);
    answer(&mut rt, OPEN, &reply("one", Some(b"not a zip")));
    assert!(editor(&rt).word.is_none() && editor(&rt).error.is_some());
    assert!(!rt.state.office_has_edits());
}

#[test]
fn a_long_document_draws_only_pages_in_view_and_follows_the_caret() {
    let text: String = (0..900)
        .map(|i| format!("Paragraph {i} has a few words about the plan for this quarter.\n\n"))
        .collect();
    let mut rt = open(&text);
    let pages = word(&rt).session.pages().len();
    assert!(pages > 20);
    assert!(word(&rt).view.drawn.len() <= 5);
    assert!(
        rt.presented(&format!("office-page-{}", pages - 1))
            .is_none()
    );
    let mut samples = Vec::new();
    for _ in 0..30 {
        let start = std::time::Instant::now();
        rt.key(KeyEvent {
            key: Key::Text("a".into()),
            mods: Mods::default(),
        });
        rt.frame(0.016);
        samples.push(start.elapsed().as_secs_f64() * 1000.);
    }
    samples.sort_by(f64::total_cmp);
    eprintln!(
        "{pages} pages, 30 keystrokes: median {:.1} ms, p95 {:.1} ms",
        samples[15], samples[28]
    );
    let end = Mods {
        cmd: true,
        ctrl: true,
        ..Default::default()
    };
    chord(&mut rt, Key::End, end);
    settle(&mut rt);
    let last = format!("office-page-{}", pages - 1);
    let [_, y, _, h] = rt.presented(&last).expect("the last page").0;
    assert!(y < SIZE.1 && y + h > 0.);
    write(&mut rt, "!");
    assert!(
        word(&rt).text().trim_end().ends_with(&pages.to_string())
            || word(&rt).text().contains("quarter.!")
    );
}

/// Outside of a scene the first pages show at once, and the others when they are laid out.
#[test]
fn pages_of_a_long_document_arrive_while_it_is_open() {
    let text: String = (0..3000)
        .map(|i| format!("Paragraph {i} has a few words about the plan for this quarter.\n\n"))
        .collect();
    let mut s = state();
    s.scene_mode = false;
    start(&mut s);
    let mut rt = Runtime::new(s, root, SIZE, Env::new(false, 1.));
    rt.use_clipboard(&clipboard::memory());
    rt.frame(0.);
    answer(&mut rt, OPEN, &reply("one", Some(&docx(&text))));
    for _ in 0..30_000 {
        if editor(&rt).word.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
        settle(&mut rt);
    }
    assert!(word(&rt).session.pages().len() >= 40);
    assert!(rt.presented("office-page-0").is_some());
    for _ in 0..3000 {
        settle(&mut rt);
        if word(&rt).session.pages().is_complete() {
            break;
        }
        assert!(super::bar::place(word(&rt)).ends_with('+'));
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    settle(&mut rt);
    let pages = word(&rt).session.pages().len();
    assert!(!super::bar::place(word(&rt)).ends_with('+'));
    // The caret went to the end when that was not laid out yet.
    rt.update(|s, _| {
        let word = Slot::Editor.get_mut(s).unwrap();
        word.session.go(Motion::Document(Side::Forward), false);
        word.reveal_later = true;
    });
    settle(&mut rt);
    let last = format!("office-page-{}", pages - 1);
    let [_, y, _, h] = rt.presented(&last).expect("the last page").0;
    assert!(y < SIZE.1 && y + h > 0.);
}

fn paste_plain(rt: &mut Runtime<AppState>) {
    let mods = Mods {
        cmd: true,
        shift: true,
        ctrl: !cfg!(target_os = "macos"),
        ..Default::default()
    };
    chord(rt, Key::Command('v'), mods);
}

#[test]
fn formatted_text_from_another_program_is_pasted_as_one_step() {
    let mut rt = open("Start");
    let board = clipboard::memory();
    rt.use_clipboard(&board);
    chord(&mut rt, Key::End, Mods::default());
    key(&mut rt, Key::Enter);
    let html = "<h2>Plan</h2><ul><li>one</li><li><b>two</b></li></ul>\
                <p>end<img src=\"https://example.com/a.png\"></p>";
    board.set_content(ClipboardContent::new("Plan\none\ntwo\nend").with_html(html));
    command(&mut rt, 'v');
    let shown = |rt: &Runtime<AppState>| {
        cowork_office::docs::read::to_markdown(word(rt).session.docx())
            .trim()
            .to_owned()
    };
    assert_eq!(shown(&rt), "Start\n\n## Plan\n\n- one\n- two\n\nend");
    assert!(
        rt.presented("office-problem").is_some(),
        "the picture that is missing is told"
    );
    command(&mut rt, 'z');
    assert_eq!(shown(&rt), "Start");
    paste_plain(&mut rt);
    assert_eq!(shown(&rt), "Start\n\nPlan\n\none\n\ntwo\n\nend");
    assert!(rt.presented("office-problem").is_none());
}

#[test]
fn a_chart_from_a_sheet_is_pasted_as_a_picture() {
    let (_, board) = crate::views::preview::sheet::tests::clips::a_copied_chart();
    let mut rt = open("Start");
    rt.use_clipboard(&board);
    chord(&mut rt, Key::End, Mods::default());
    command(&mut rt, 'v');
    let shown = cowork_office::docs::read::to_markdown(word(&rt).session.docx());
    assert_eq!(shown.trim(), "Start\n\n[picture]");
}

#[test]
fn a_copy_goes_to_another_document_until_something_else_is_copied() {
    let mut rt = open("## Plan\n\n3. three\n4. four");
    let board = clipboard::memory();
    rt.use_clipboard(&board);
    command(&mut rt, 'a');
    command(&mut rt, 'c');
    let content = board.content().unwrap();
    assert_eq!(content.text(), "Plan\nthree\nfour");
    assert!(content.html().unwrap().contains("<h2>"));

    rt.state.preview_ui.office = None;
    start(&mut rt.state);
    rt.frame(0.016);
    answer(&mut rt, OPEN, &reply("one", Some(&docx("Other"))));
    chord(&mut rt, Key::End, Mods::default());
    key(&mut rt, Key::Enter);
    command(&mut rt, 'v');
    let shown = |rt: &Runtime<AppState>| {
        cowork_office::docs::read::to_markdown(word(rt).session.docx())
            .trim()
            .to_owned()
    };
    assert_eq!(shown(&rt), "Other\n\n## Plan\n\n3. three\n4. four");
    assert!(
        !rt.state
            .preview_ui
            .word_clip
            .as_ref()
            .unwrap()
            .text()
            .is_empty()
    );

    // The same words from somewhere else are not that copy.
    command(&mut rt, 'z');
    board.set_content(ClipboardContent::new("Plan\nthree\nfour"));
    command(&mut rt, 'v');
    assert_eq!(shown(&rt), "Other\n\nPlan\n\nthree\n\nfour");
}

#[test]
fn a_preview_selects_copies_and_searches_but_never_changes() {
    let mut s = state();
    let file = WordPreview::open(&docx("Read these words.")).unwrap();
    let slot = Slot::Preview(file.0.id);
    s.active_file_preview.as_mut().unwrap().image = Some(PreviewImage::Word(file));
    let mut rt = Runtime::new(s, root, SIZE, Env::new(false, 1.));
    let board = clipboard::memory();
    rt.use_clipboard(&board);
    rt.frame(0.);
    settle(&mut rt);
    let [left, right, y] = find(&rt, slot, "these");
    rt.pointer_move((left + right) / 2., y);
    for _ in 0..2 {
        rt.pointer_down((left + right) / 2., y);
        rt.pointer_up((left + right) / 2., y);
    }
    settle(&mut rt);
    command(&mut rt, 'c');
    assert_eq!(board.text().unwrap().as_str(), "these");
    write(&mut rt, "x");
    key(&mut rt, Key::Backspace);
    let shown = slot.get(&rt.state).unwrap();
    assert!(shown.text().contains("Read these words.") && !shown.session.dirty());
    command(&mut rt, 'f');
    assert_eq!(
        slot.get(&rt.state)
            .unwrap()
            .find
            .as_ref()
            .unwrap()
            .found
            .len(),
        1
    );
    rt.state.active_file_preview = None;
    settle(&mut rt);
    assert!(
        rt.state.preview_ui.word.is_empty(),
        "a closed preview is let go"
    );
}

#[test]
fn an_edited_document_stays_open_whatever_takes_its_place() {
    let mut rt = open("Read these words.");
    write(&mut rt, "More. ");
    assert!(editor(&rt).dirty());
    crate::views::preview::tests::try_every_way_out(&mut rt.state, |s| {
        let office = s.preview_ui.office.as_deref();
        office.is_some_and(|e| {
            e.dirty() && Some(&e.path) == s.active_file_preview.as_ref().map(|p| &p.path)
        })
    });
}

/// Announces that the file changed, and answers the request that reads it again.
fn change_on_disk(rt: &mut Runtime<AppState>, reply: &Value) {
    let params = json!({"path": "/demo/Brief.docx", "kind": "changed"});
    rt.state.apply_workspace_file_changed("ws", &params);
    let id = editor(rt).looking.expect("a request for the newer file");
    assert!(rt.state.handle_office_response("ws", id, OPEN, Ok(reply)));
    settle(rt);
}

#[test]
fn a_change_by_another_program_shows_at_once_and_can_be_undone() {
    let mut rt = open("Words.");
    // The app's own save is announced too, and changes nothing.
    change_on_disk(&mut rt, &reply("one", Some(&docx("Never shown."))));
    assert!(word(&rt).text().contains("Words.") && editor(&rt).outcome.is_empty());
    change_on_disk(&mut rt, &reply("two", Some(&docx("By an agent."))));
    assert!(word(&rt).text().contains("By an agent."));
    let e = editor(&rt);
    assert!(!e.dirty() && !e.stale && e.outcome == "Updated from disk");
    assert_eq!(e.version.as_ref().unwrap().fingerprint, "two");
    command(&mut rt, 'z');
    assert!(word(&rt).text().contains("Words.") && editor(&rt).dirty());
}

#[test]
fn a_change_by_another_program_never_replaces_edits() {
    let mut rt = open("Words.");
    write(&mut rt, "new ");
    change_on_disk(&mut rt, &reply("two", Some(&docx("By an agent."))));
    let e = editor(&rt);
    assert!(e.dirty() && e.stale && e.newer.is_none());
    assert_eq!(e.version.as_ref().unwrap().fingerprint, "one");
    assert!(word(&rt).text().contains("new Words."));
    assert!(rt.presented("office-save-copy").is_some());
    // Without the edits there is nothing to keep.
    for _ in 0..4 {
        command(&mut rt, 'z');
    }
    assert!(!editor(&rt).dirty());
    change_on_disk(&mut rt, &reply("two", Some(&docx("By an agent."))));
    assert!(word(&rt).text().contains("By an agent."));
    assert!(!editor(&rt).stale && editor(&rt).error.is_none());
}

#[test]
fn a_change_during_a_save_is_looked_at_afterwards() {
    let mut rt = open("Words.");
    write(&mut rt, "new ");
    command(&mut rt, 's');
    let params = json!({"path": "/demo/Brief.docx", "kind": "changed"});
    rt.state.apply_workspace_file_changed("ws", &params);
    assert!(editor(&rt).looking.is_none());
    settle(&mut rt);
    answer(&mut rt, SAVE, &reply("two", None));
    let id = editor(&rt).looking.expect("a look after the save");
    let file = docx("By an agent.");
    let newer = reply("three", Some(&file));
    assert!(rt.state.handle_office_response("ws", id, OPEN, Ok(&newer)));
    settle(&mut rt);
    assert!(word(&rt).text().contains("By an agent."));
}

/// The page, in the width that it has, and the comments of a preview that is this wide.
fn preview_with_a_comment(size: (f32, f32)) -> ([f32; 4], [f32; 4]) {
    let mut session = Session::open(&docx("Read these words."), "Reader").unwrap();
    session.select_all();
    session.comment("Is it right?").unwrap();
    let bytes = cowork_office::docs::session::save(session.snapshot()).unwrap();
    let mut s = state();
    let file = WordPreview::open(&bytes).unwrap();
    let slot = Slot::Preview(file.0.id);
    s.active_file_preview.as_mut().unwrap().image = Some(PreviewImage::Word(file));
    let mut rt = Runtime::new(s, root, size, Env::new(false, 1.));
    // Nothing else happens in between. An update would let the layout settle for longer.
    for _ in 0..8 {
        rt.frame(0.1);
    }
    let at = |name: &str| rt.presented(&slot.key(name)).unwrap().0;
    (at("page-0"), at("comments"))
}

#[test]
fn a_preview_with_comments_fills_the_width_from_the_start() {
    let (page, comments) = preview_with_a_comment((640., 760.));
    assert!(page[2] > 560., "{page:?}");
    assert!(comments[1] > page[1] && comments[3] < 150., "{comments:?}");
    let (page, comments) = preview_with_a_comment((1000., 760.));
    assert!(
        page[2] > 640. && page[0] + page[2] < comments[0],
        "{page:?} {comments:?}"
    );
}
