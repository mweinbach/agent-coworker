//! Charts and pictures on the clipboard.

use cowork_office::sheets::model::{Drawing, DrawingKind};
use rune::ClipboardImage;
use rune::clipboard::{self, MemoryClipboard};

use super::*;

fn with_board(mut rt: Rt) -> (Rt, MemoryClipboard) {
    let board = clipboard::memory();
    rt.use_clipboard(&board);
    (rt, board)
}

/// A command key, and the frames that the clipboard takes to answer.
fn chord(rt: &mut Rt, c: char) {
    rt.key(KeyEvent {
        key: Key::Command(c),
        mods: CMD,
    });
    for _ in 0..4 {
        rt.frame(0.016);
    }
    settle(rt);
}

fn chart_op(at: &str) -> Value {
    json!({"op": "add_chart", "sheet": "Data", "type": "column", "range": "A1:C4", "title": "Plan", "at": at, "width": 200, "height": 120})
}

fn charted() -> Rt {
    let mut rt = plan();
    edit(&mut rt, chart_op("E2"));
    saved(&mut rt, "v1");
    press_on(&mut rt, "sheet-drawing-0-0");
    rt
}

/// A chart on the clipboard, and what the app remembers of it, for tests of other editors.
pub(crate) fn a_copied_chart() -> (CopiedDrawing, MemoryClipboard) {
    let (mut rt, board) = with_board(charted());
    chord(&mut rt, 'c');
    let copied = rt.state.preview_ui.copied_drawing.take();
    (copied.unwrap(), board)
}

fn drawings(rt: &Rt) -> &[Drawing] {
    &sheet(rt).sheet().drawings
}

fn corner(drawing: &Drawing) -> String {
    let from = &drawing.anchor.from;
    Area::cell(from.row, from.col).to_string()
}

fn chart_in(drawing: &Drawing) -> &cowork_office::sheets::charts::Chart {
    match &drawing.kind {
        DrawingKind::Chart(chart) => chart,
        other => panic!("{other:?}"),
    }
}

/// Opens another file in the same window.
fn open(rt: &mut Rt, path: &str, mut other: AppState) {
    let mut preview = other.active_file_preview.take().unwrap();
    preview.path = path.into();
    rt.update(move |s, _| {
        s.active_file_preview = Some(preview);
        s.sync_preview_ui();
    });
    settle(rt);
    settle(rt);
}

fn another() -> AppState {
    let bytes = blank_xlsx(&["Report".to_owned()]).unwrap();
    state("report.xlsx", bytes)
}

fn picture(width: u32, height: u32) -> ClipboardImage {
    let rgba = [200, 30, 30, 255].repeat((width * height) as usize);
    ClipboardImage::from_rgba(width, height, &rgba).unwrap()
}

#[test]
fn a_chart_is_copied_and_pasted_with_the_keyboard() {
    let (mut rt, board) = with_board(charted());
    chord(&mut rt, 'c');
    let offered = board.content().expect("something was copied");
    // Other apps get a sharp picture of it, and no text that they would prefer.
    assert!(offered.text().is_empty());
    assert_eq!(offered.image().unwrap().size(), (400, 240));
    let before = sent(&rt).len();

    // Next to the original, and chosen.
    chord(&mut rt, 'v');
    assert_eq!(drawings(&rt).len(), 2);
    let place = |rt: &Rt, i: usize| sheet(rt).frame(i).unwrap();
    let (first, second) = (place(&rt, 0), place(&rt, 1));
    assert!((second.0 - first.0 - 12.0).abs() < 0.1 && (second.1 - first.1 - 12.0).abs() < 0.1);
    assert_eq!((second.2, second.3), (200.0, 120.0));
    assert_eq!(sheet(&rt).picked.as_ref().unwrap().index, 1);
    assert_eq!(
        chart_in(&drawings(&rt)[1]).plots,
        chart_in(&drawings(&rt)[0]).plots
    );
    assert_eq!(sent(&rt).len(), before + 1);
    let op = sent(&rt).last().unwrap()["operations"][0]["operation"].clone();
    assert_eq!(op["op"], "copy_drawing");
    saved(&mut rt, "v2");

    // The next one goes on from there, and into a chosen cell when no chart is chosen.
    chord(&mut rt, 'v');
    assert!((place(&rt, 2).0 - first.0 - 24.0).abs() < 0.1);
    click(&mut rt, "B9");
    chord(&mut rt, 'v');
    assert_eq!(corner(&drawings(&rt)[3]), "B9");
    chord(&mut rt, 'z');
    assert_eq!(drawings(&rt).len(), 3);
}

#[test]
fn a_cut_chart_goes_to_another_sheet() {
    let (mut rt, _board) = with_board(charted());
    edit(&mut rt, json!({"op": "add_sheet", "name": "Other"}));
    rt.update(|s, _| view_mut(s).unwrap().show_sheet(0));
    settle(&mut rt);
    press_on(&mut rt, "sheet-drawing-0-0");
    chord(&mut rt, 'x');
    assert!(drawings(&rt).is_empty());
    rt.update(|s, _| view_mut(s).unwrap().show_sheet(1));
    settle(&mut rt);
    click(&mut rt, "C3");
    chord(&mut rt, 'v');
    let new = &drawings(&rt)[0];
    assert_eq!(corner(new), "C3");
    // It still shows the cells of the first sheet.
    let series = &chart_in(new).plots[0].series;
    assert_eq!(series[0].values_ref.as_deref(), Some("Data!$B$2:$B$4"));
    assert_eq!(sheet(&rt).error, None);
}

#[test]
fn a_chart_goes_to_another_workbook_with_its_values() {
    let (mut rt, _board) = with_board(charted());
    chord(&mut rt, 'c');
    open(&mut rt, "/ws/sub/report.xlsx", another());
    click(&mut rt, "B2");
    chord(&mut rt, 'v');
    let chart = chart_in(&drawings(&rt)[0]);
    assert_eq!(chart.title, "Plan");
    assert_eq!(
        chart.plots[0].series[1].values,
        [Some(6.0), Some(4.0), Some(9.0)]
    );
    let notice = sheet(&rt).error.clone().unwrap();
    assert!(notice.contains("linked to book.xlsx"), "{notice}");
    let bytes = sheet(&rt).file.bytes().clone();
    let links = "xl/externalLinks/_rels/externalLink1.xml.rels";
    let links = cowork_office::sheets::part_bytes(&bytes, links).unwrap();
    assert!(
        String::from_utf8(links)
            .unwrap()
            .contains("file:///ws/book.xlsx")
    );
    // The server can repeat it without the first workbook.
    let request = sent(&rt).last().unwrap().clone();
    let ops: Vec<Value> = request["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["operation"].clone())
        .collect();
    let blank = blank_xlsx(&["Report".to_owned()]).unwrap();
    let again = edit_file(
        &blank,
        "a.xlsx",
        "a.xlsx",
        &parse_ops(&json!(ops)).unwrap(),
        None,
    );
    assert_eq!(&again.unwrap().bytes[..], &bytes[..]);
}

#[test]
fn pictures_from_other_apps_are_pasted_and_copied() {
    let (mut rt, board) = with_board(plan());
    board.set_content(ClipboardContent::new("").with_image(picture(40, 20)));
    click(&mut rt, "B2");
    chord(&mut rt, 'v');
    assert_eq!(corner(&drawings(&rt)[0]), "B2");
    let (.., width, height) = sheet(&rt).frame(0).unwrap();
    assert_eq!((width, height), (30.0, 15.0));
    // Text that comes with a picture of itself stays text.
    click(&mut rt, "A9");
    board.set_content(ClipboardContent::new("words").with_image(picture(40, 20)));
    chord(&mut rt, 'v');
    assert_eq!((drawings(&rt).len(), shown(&rt, "A9")), (1, "words".into()));

    press_on(&mut rt, "sheet-drawing-0-0");
    chord(&mut rt, 'c');
    assert!(board.content().unwrap().image().is_some());
    chord(&mut rt, 'd');
    assert_eq!(drawings(&rt).len(), 2);
    open(&mut rt, "/ws/report.xlsx", another());
    click(&mut rt, "A1");
    chord(&mut rt, 'v');
    assert!(matches!(drawings(&rt)[0].kind, DrawingKind::Picture { .. }));
    assert_eq!(sheet(&rt).error, None);
}

#[test]
fn picture_files_are_pasted_beside_each_other() {
    let folder = tempfile::tempdir().unwrap();
    let files: Vec<_> = ["a.png", "b.PNG", "c.txt"]
        .map(|n| folder.path().join(n))
        .into();
    files
        .iter()
        .for_each(|f| std::fs::write(f, picture(8, 8).png()).unwrap());
    let mut rt = plan();
    click(&mut rt, "B2");
    let list = files.clone();
    rt.update(move |s, _| {
        let content = ClipboardContent::new("a.png").with_files(list);
        paste(s, &content, false);
    });
    settle(&mut rt);
    assert_eq!(drawings(&rt).len(), 2);
    let request = sent(&rt).last().unwrap().to_string();
    assert!(
        request.contains("data") && !request.contains("a.png"),
        "{request}"
    );
    chord(&mut rt, 'z');
    assert!(drawings(&rt).is_empty());

    std::fs::remove_file(&files[0]).unwrap();
    rt.update(move |s, _| {
        paste(s, &ClipboardContent::new("").with_files(files), false);
    });
    settle(&mut rt);
    assert!(
        sheet(&rt)
            .error
            .as_ref()
            .unwrap()
            .contains("a.png could not be read")
    );
}

#[test]
fn large_pictures_are_saved_with_the_whole_file() {
    let mut rt = plan();
    // Noise does not get smaller.
    let mut seed = 7_u32;
    let rgba: Vec<u8> = (0..700 * 700 * 4)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        })
        .collect();
    let image = ClipboardImage::from_rgba(700, 700, &rgba).unwrap();
    rt.update(move |s, _| paste(s, &ClipboardContent::new("").with_image(image), false));
    settle(&mut rt);
    assert_eq!(drawings(&rt).len(), 1);
    let operation = sent(&rt).last().unwrap()["operations"][0].clone();
    assert_eq!(operation["type"], "replace");
    std::fs::remove_file(operation["path"].as_str().unwrap()).unwrap();
}

#[test]
fn text_files_take_no_charts() {
    let (mut rt, _board) = with_board(charted());
    chord(&mut rt, 'c');
    open(&mut rt, "/ws/a.csv", state("a.csv", b"a,b\n1,2\n".to_vec()));
    click(&mut rt, "A1");
    chord(&mut rt, 'v');
    assert!(sheet(&rt).error.as_ref().unwrap().contains("text file"));
    assert_eq!(shown(&rt, "A1"), "a");
}

#[test]
fn a_chart_in_a_file_that_can_only_be_read_is_copied_from_the_menu() {
    let bytes = sheet(&charted()).file.bytes().to_vec();
    let mut only_read = state("locked.xlsx", bytes);
    let preview = only_read.active_file_preview.as_mut().unwrap();
    preview.spreadsheet.as_mut().unwrap().is_read_only = true;
    only_read.preview_ui.sheet = None;
    only_read.sync_preview_ui();
    let root = |s: &AppState, cx: &mut rune::Cx<AppState>| {
        let (kit, t) = crate::theme::build_kit(true, false, false);
        let mut layer = Vec::new();
        push_menus(s, &kit, &t, &mut layer);
        rune_kit::root(render_preview_root(s, cx), layer)
    };
    let env = rune::Env::new(true, 1.0);
    let (mut rt, board) = with_board(Runtime::new(only_read, root, (760.0, 480.0), env));
    settle(&mut rt);
    settle(&mut rt);
    let (x, y) = middle(&rt, "sheet-drawing-0-0");
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    settle(&mut rt);
    // Copying is all that can be done here.
    press_on(&mut rt, "sheet-drawing-menu");
    settle(&mut rt);
    assert!(board.content().unwrap().image().is_some());
    chord(&mut rt, 'v');
    assert_eq!(drawings(&rt).len(), 1);
}
