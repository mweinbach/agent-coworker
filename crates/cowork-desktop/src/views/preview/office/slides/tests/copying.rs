//! Copying, pasting, and arranging as someone does it: with keys, the pointer, and menus.

use super::*;
use rune::clipboard::{self, MemoryClipboard};
use rune::{ClipboardContent, ClipboardImage, PhysicalInput};

fn with_board(mut rt: Runtime<AppState>) -> (Runtime<AppState>, MemoryClipboard) {
    let board = clipboard::memory();
    rt.use_clipboard(&board);
    (rt, board)
}

/// A command key, and the frames that the clipboard takes to answer.
fn chord(rt: &mut Runtime<AppState>, c: char) {
    key(rt, Key::Command(c), command());
    for _ in 0..3 {
        rt.frame(0.016);
    }
}

fn shift(mut mods: Mods) -> Mods {
    mods.shift = true;
    mods
}

/// Shows another deck in the same window, as opening its file does.
fn switch_to(rt: &mut Runtime<AppState>, path: &str, bytes: &[u8]) {
    let preview = rt.state.active_file_preview.as_mut().unwrap();
    preview.path = path.into();
    rt.state.sync_preview_ui();
    assert!(rt.state.preview_ui.office.is_none());
    open_sample(&mut rt.state, bytes);
    rt.frame(0.016);
    rt.frame(0.016);
    click(rt, "slides-thumb-0");
}

fn place(rt: &Runtime<AppState>, shape: &str) -> (f32, f32) {
    let r = deck(rt).shape(shape).unwrap().rect;
    (r.x, r.y)
}

fn only(rt: &Runtime<AppState>) -> String {
    let [one] = deck(rt).selected.as_slice() else {
        panic!("{:?}", deck(rt).selected);
    };
    one.clone()
}

fn undo_all(rt: &mut Runtime<AppState>) -> usize {
    let mut count = 0;
    while deck(rt).is_dirty() {
        with(&mut rt.state, |e| e.step(true));
        count += 1;
    }
    count
}

/// One slide with three boxes that do not line up.
fn boxes() -> Runtime<AppState> {
    let mut operations = Vec::new();
    for (i, (x, y)) in [(50, 60), (200, 90), (500, 200)].into_iter().enumerate() {
        operations.push(json!({
            "op": "add_shape", "slide": 1, "geometry": "rect", "text": format!("Box {i}"),
            "x": x, "y": y, "width": 80, "height": 50
        }));
    }
    let mut rt = open_with(&operations);
    click(&mut rt, "slides-thumb-0");
    rt
}

#[test]
fn shapes_paste_beside_themselves_and_in_place_on_other_slides() {
    let (mut rt, board) = with_board(boxes());
    let at = middle_of(&rt, 0);
    press(&mut rt, at, at);
    let old = only(&rt);
    let from = place(&rt, &old);
    chord(&mut rt, 'c');
    assert_eq!(board.text().unwrap().as_str(), "Box 0");
    assert!(!deck(&rt).is_dirty());
    chord(&mut rt, 'v');
    let first = place(&rt, &only(&rt));
    assert_eq!(first, (from.0 + 12., from.1 + 12.));
    chord(&mut rt, 'v');
    assert_eq!(place(&rt, &only(&rt)), (from.0 + 24., from.1 + 24.));
    assert_eq!(undo_all(&mut rt), 2);

    with(&mut rt.state, |e| e.add_slide(None));
    rt.frame(0.016);
    chord(&mut rt, 'v');
    assert_eq!(place(&rt, &only(&rt)), from);
    assert_eq!(undo_all(&mut rt), 2);
}

#[test]
fn a_cut_shape_goes_to_another_deck_with_its_chart() {
    let chart = json!({
        "op": "add_chart", "slide": 1, "type": "column", "categories": ["Q1", "Q2"],
        "series": [{ "name": "Moved sales", "values": [4, 5] }],
        "x": 60, "y": 80, "width": 400, "height": 250
    });
    let (mut rt, _board) = with_board(open_with(&[chart]));
    click(&mut rt, "slides-thumb-0");
    let at = middle_of(&rt, 0);
    press(&mut rt, at, at);
    chord(&mut rt, 'x');
    assert!(deck(&rt).shapes().is_empty());
    assert_eq!(undo_all(&mut rt), 1);

    switch_to(&mut rt, "/demo/Other.pptx", &sample());
    let count = deck(&rt).shapes().len();
    chord(&mut rt, 'v');
    assert_eq!(deck(&rt).shapes().len(), count + 1);
    assert_eq!(place(&rt, &only(&rt)), (60., 80.));
    assert_eq!(deck(&rt).shape(&only(&rt)).unwrap().kind, "chart");
    assert_eq!(undo_all(&mut rt), 1);
}

#[test]
fn slides_chosen_in_the_list_are_copied_and_cut_together() {
    let (mut rt, _board) = with_board(open_deck());
    click(&mut rt, "slides-thumb-1");
    let [x, y, w, h] = rt.presented("slides-thumb-2").unwrap().0;
    rt.physical_input(PhysicalInput::Modifiers(shift(Mods::default())));
    press(&mut rt, [x + w / 2., y + h / 2.], [x + w / 2., y + h / 2.]);
    rt.physical_input(PhysicalInput::Modifiers(Mods::default()));
    assert_eq!(deck(&rt).chosen_slides().len(), 2);
    chord(&mut rt, 'x');
    assert_eq!(deck(&rt).count(), 1);
    chord(&mut rt, 'v');
    let e = deck(&rt);
    assert_eq!((e.count(), e.index(), e.chosen_slides().len()), (3, 2, 2));
    // Another paste comes after the first one.
    chord(&mut rt, 'v');
    assert_eq!((deck(&rt).count(), deck(&rt).index()), (5, 4));
    assert_eq!(undo_all(&mut rt), 3);

    // A deck keeps at least one slide.
    with(&mut rt.state, |e| {
        e.choose_slide(0);
        e.pick_slide(2, true);
    });
    chord(&mut rt, 'x');
    assert_eq!(deck(&rt).count(), 3);
    assert!(deck(&rt).error.is_some());

    // The words and notes come along to another deck.
    click(&mut rt, "slides-thumb-1");
    chord(&mut rt, 'c');
    let spec = json!({ "theme": "midnight", "slides": [{ "layout": "blank" }] });
    let (other, _) =
        cowork_office::slides::create(spec.as_object().unwrap(), &Files::default()).unwrap();
    switch_to(&mut rt, "/demo/Other.pptx", &other.save().unwrap());
    chord(&mut rt, 'v');
    assert_eq!((deck(&rt).count(), deck(&rt).index()), (2, 1));
    assert_eq!(deck(&rt).notes.text, "Say hello.");
    assert!(saved_text(&mut rt).contains("Growth"));
}

#[test]
fn shift_and_the_arrows_choose_slides() {
    let mut rt = open_deck();
    click(&mut rt, "slides-thumb-0");
    let chosen = |rt: &Runtime<AppState>| (deck(rt).index(), deck(rt).chosen_slides().len());
    for (press, expected) in [
        (Key::Down, (1, 2)),
        (Key::Down, (2, 3)),
        (Key::Down, (2, 3)),
        (Key::Up, (1, 2)),
        (Key::Up, (0, 1)),
    ] {
        key(&mut rt, press, shift(Mods::default()));
        assert_eq!(chosen(&rt), expected);
    }
    with(&mut rt.state, |e| {
        e.pick_slide(2, false);
        assert_eq!(e.chosen_slides().len(), 2);
        // Taking out the open slide opens the other one.
        e.pick_slide(0, false);
        assert_eq!((e.index(), e.chosen_slides().len()), (2, 1));
    });
}

fn picture() -> ClipboardContent {
    let image = ClipboardImage::from_rgba(2, 1, &[255, 0, 0, 255, 0, 0, 255, 255]).unwrap();
    ClipboardContent::new("").with_image(image)
}

#[test]
fn what_other_apps_copied_becomes_pictures_and_text_boxes() {
    let (mut rt, board) = with_board(boxes());
    let at = middle_of(&rt, 0);
    press(&mut rt, at, at);
    chord(&mut rt, 'c');
    // The other app copied last, so its copy counts.
    board.set_content(picture());
    chord(&mut rt, 'v');
    assert_eq!(deck(&rt).shape(&only(&rt)).unwrap().kind, "picture");
    board.set_text("Pasted line\r\nand another\r\n");
    chord(&mut rt, 'v');
    assert_eq!(deck(&rt).shape(&only(&rt)).unwrap().kind, "text");
    let text = saved_text(&mut rt);
    assert!(
        text.contains("Pasted line") && text.contains("and another"),
        "{text}"
    );
    assert_eq!(undo_all(&mut rt), 2);

    board.set_text(&"word ".repeat(10_000));
    chord(&mut rt, 'v');
    assert!(deck(&rt).error.is_some() && !deck(&rt).is_dirty());

    let path = std::env::temp_dir().join("notes.txt");
    board.set_content(ClipboardContent::new("notes.txt").with_files([path]));
    chord(&mut rt, 'v');
    assert!(deck(&rt).error.is_some() && !deck(&rt).is_dirty());
}

#[test]
fn while_typing_the_clipboard_holds_words() {
    let (mut rt, board) = with_board(typing_in_a_list());
    put_caret(&mut rt, 0, 5);
    chord(&mut rt, 'c');
    assert_eq!(board.text().unwrap().as_str(), "First");
    put_caret(&mut rt, usize::MAX, usize::MAX);
    chord(&mut rt, 'v');
    assert_eq!(
        deck(&rt).typing.as_ref().unwrap().edit.text,
        "First\nSecondFirst"
    );
    let count = deck(&rt).shapes().len();
    // A picture has no place among the words.
    board.set_content(picture());
    chord(&mut rt, 'v');
    assert!(deck(&rt).typing.is_none());
    assert_eq!(deck(&rt).shapes().len(), count + 1);
    assert!(saved_text(&mut rt).contains("SecondFirst"));
}

#[test]
fn shapes_group_and_change_order_from_the_keyboard() {
    let mut rt = boxes();
    let order = |rt: &Runtime<AppState>| -> Vec<String> {
        let shapes = deck(rt).shapes().iter();
        shapes
            .filter(|s| s.parent.is_none())
            .map(|s| s.id.clone())
            .collect()
    };
    let ids = order(&rt);
    let at = middle_of(&rt, 0);
    press(&mut rt, at, at);
    key(&mut rt, Key::Command(']'), command());
    assert_eq!(order(&rt), [&*ids[1], &*ids[0], &*ids[2]]);
    key(&mut rt, Key::Command(']'), shift(command()));
    assert_eq!(order(&rt), [&*ids[1], &*ids[2], &*ids[0]]);
    key(&mut rt, Key::Command('['), shift(command()));
    assert_eq!(order(&rt), ids);

    chord(&mut rt, 'a');
    chord(&mut rt, 'g');
    let group = only(&rt);
    assert_eq!(deck(&rt).shape(&group).unwrap().kind, "group");
    assert_eq!(order(&rt), [group]);
    key(&mut rt, Key::Command('g'), shift(command()));
    assert_eq!(order(&rt), ids);
    assert_eq!(deck(&rt).selected.len(), 3);
    assert_eq!(undo_all(&mut rt), 5);
}

#[test]
fn the_arrange_menu_spreads_and_lines_up_shapes() {
    let mut rt = boxes();
    chord(&mut rt, 'a');
    with(&mut rt.state, |e| {
        e.arrange(json!({ "op": "distribute_shapes", "direction": "horizontal" }));
        e.arrange(json!({ "op": "align_shapes", "to": "top" }));
    });
    rt.frame(0.016);
    let places: Vec<_> = deck(&rt).selected.iter().map(|id| place(&rt, id)).collect();
    assert_eq!(places, [(50., 60.), (275., 60.), (500., 60.)]);
    assert_eq!(deck(&rt).selected.len(), 3);
    assert_eq!(undo_all(&mut rt), 2);
}

#[test]
fn a_right_click_selects_and_offers_what_can_be_done() {
    let (mut rt, board) = with_board(boxes());
    let secondary = |rt: &mut Runtime<AppState>, [x, y]: [f32; 2]| {
        rt.pointer_move(x, y);
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(0.3);
        rt.frame(0.3);
    };
    let at = middle_of(&rt, 1);
    secondary(&mut rt, at);
    let own = deck(&rt).shapes()[1].id.clone();
    assert_eq!(only(&rt), own);
    assert!(matches!(deck(&rt).menu, Some(Menu::Shape(..))));
    assert!(rt.presented("slides-shape-menu").is_some());
    // From the first item, which has the focus, to the second.
    key(&mut rt, Key::Down, Mods::default());
    key(&mut rt, Key::Enter, Mods::default());
    rt.frame(0.3);
    assert_eq!(deck(&rt).menu, None);
    assert_eq!(board.text().unwrap().as_str(), "Box 1");

    // An empty place offers only to paste.
    let empty = on_slide(&rt, [700., 450.]);
    secondary(&mut rt, empty);
    assert!(deck(&rt).selected.is_empty());
    key(&mut rt, Key::Enter, Mods::default());
    for _ in 0..3 {
        rt.frame(0.3);
    }
    assert_eq!(deck(&rt).shapes().len(), 4);
}

#[test]
fn a_message_that_goes_away_leaves_the_keys_with_the_slide() {
    let mut rt = open_with(&[
        json!({ "op": "add_slide", "layout": "title", "title": "Plan", "position": 1 }),
        json!({ "op": "add_shape", "slide": 1, "geometry": "rect", "x": 50, "y": 60, "width": 80, "height": 50 }),
    ]);
    click(&mut rt, "slides-thumb-0");
    chord(&mut rt, 'a');
    chord(&mut rt, 'g');
    let error = deck(&rt).error.clone().unwrap();
    assert!(
        error.contains("is a placeholder") && !error.starts_with("The shape"),
        "{error}"
    );
    chord(&mut rt, 'd');
    assert!(deck(&rt).error.is_none());
    let copy = deck(&rt).selected[0].clone();
    let before = place(&rt, &copy);
    key(&mut rt, Key::Right, Mods::default());
    assert!(place(&rt, &copy).0 > before.0);
}

/// What a browser and a spreadsheet put on the clipboard.
const WEB_PAGE: &str = r##"<h2 style="font-family:Georgia;color:#222">Studio visit</h2>
<p style="font-size:14px;color:#444">Finch Films showed us <b>two rooms</b>, with
<a href="https://example.com/rooms">photos online</a> and <span style="color:#c00000">a quote</span>. <a href="#top">Up</a></p>
<ol><li>Room A<ul><li>Daylight</li></ul></li><li>Room B</li></ol>
<img src="https://example.com/room.png">"##;
const CELLS: &str = r##"<table border="1"><tr><td><b>Room</b></td><td><b>Day rate</b></td><td><b>Notes</b></td></tr>
<tr><td>A</td><td style="text-align:right">$900</td><td rowspan="2">Both need a deposit</td></tr>
<tr><td>B</td><td style="text-align:right">$650</td></tr></table>"##;

#[test]
fn web_pages_and_cells_paste_with_their_formatting() {
    let (mut rt, board) = with_board(boxes());
    let copied = |html: &str| {
        let text = cowork_office::html::read(html).text();
        ClipboardContent::new(text).with_html(html)
    };
    board.set_content(copied(WEB_PAGE));
    chord(&mut rt, 'v');
    let error = deck(&rt).error.clone().unwrap();
    assert!(error.starts_with("A picture was left out"), "{error}");
    assert_eq!(deck(&rt).shape(&only(&rt)).unwrap().kind, "text");
    let (text, table) = {
        let part = deck(&rt).part().unwrap().to_owned();
        let xml = |rt: &Runtime<AppState>| {
            let bytes = deck(rt).now.deck.clone().save().unwrap();
            let mut zip = cowork_office::zip_guard::open_bounded_zip(&bytes).unwrap();
            cowork_office::zip_guard::read_zip_text(&mut zip, &part).unwrap()
        };
        let text = xml(&rt);
        board.set_content(copied(CELLS));
        chord(&mut rt, 'v');
        (text, xml(&rt))
    };
    for part in [
        "hlinkClick",
        "buAutoNum",
        "buChar",
        r#"lvl="1""#,
        "C00000",
        r#"b="1""#,
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.contains("Georgia") && !text.contains("444444"));
    assert_eq!(deck(&rt).shape(&only(&rt)).unwrap().kind, "table");
    assert!(table.contains(r#"rowSpan="2""#) && table.contains(r#"firstRow="1""#));

    // Without formatting it is text in a box, and so is a copied shape.
    key(&mut rt, Key::Command('v'), shift(command()));
    for _ in 0..3 {
        rt.frame(0.016);
    }
    assert_eq!(deck(&rt).shape(&only(&rt)).unwrap().kind, "text");
    assert_eq!(undo_all(&mut rt), 3);
}

#[test]
fn a_chart_from_a_sheet_stays_a_chart() {
    let (copied, board) = crate::views::preview::sheet::tests::clips::a_copied_chart();
    let mut rt = boxes();
    rt.use_clipboard(&board);
    rt.state.preview_ui.copied_drawing = Some(copied);
    let before = deck(&rt).shapes().len();
    chord(&mut rt, 'v');
    assert_eq!(deck(&rt).shapes().len(), before + 1);
    let read = deck(&rt).now.deck.read_slide(0, Default::default());
    let read = read.unwrap().to_string();
    for part in ["\"type\":\"chart\"", "column", "Plan", "Jan", "Actual"] {
        assert!(read.contains(part), "{part}: {read}");
    }
    assert_eq!(undo_all(&mut rt), 1);

    // Without what the app remembers, the picture is left.
    rt.state.preview_ui.copied_drawing = None;
    chord(&mut rt, 'v');
    assert_eq!(deck(&rt).shapes().len(), before + 1);
}
