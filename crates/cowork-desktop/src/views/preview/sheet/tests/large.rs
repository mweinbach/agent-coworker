//! Files that are too large to send, to keep whole for each undo step, or to open at once.

use std::path::PathBuf;

use super::*;
use crate::actions::NativeAction;
use crate::native::file_preview_read::{load_file_preview_state, preview_max_bytes};
use crate::views::preview::opening;

/// A text file of more than one megabyte. Its changes are made in the background.
fn long_text() -> Rt {
    use std::fmt::Write;
    let mut text = String::from("name,amount\n");
    for i in 0..60_000 {
        writeln!(text, "a customer with number {i},{i}").unwrap();
    }
    let mut rt = runtime(state("long.csv", text.into_bytes()));
    rt.state.services.poll_waker = Some(Arc::new(|| {}));
    rt
}

fn set(rt: &mut Rt, cell: &str, text: &str) {
    choose(rt, cell);
    type_ahead(rt, text);
    press_key(rt, Key::Enter, NONE);
    wait(rt);
}

fn staged(op: &Value) -> PathBuf {
    assert_eq!(op["type"], "replace");
    op["path"].as_str().unwrap().into()
}

#[test]
fn a_large_file_is_prepared_for_the_server_and_undone() {
    let mut rt = long_text();
    let first = sheet(&rt).file.bytes().clone();
    set(&mut rt, "B2", "first");
    let one = staged(&sheet(&rt).in_flight[0]);
    assert_eq!(std::fs::read(&one).unwrap(), **sheet(&rt).file.bytes());
    assert_eq!(
        sheet(&rt).in_flight[0]["size"],
        sheet(&rt).file.bytes().len()
    );

    // A newer file takes the place of one that was not sent. The one on its way stays.
    set(&mut rt, "B3", "second");
    let two = staged(&sheet(&rt).unsent[0]);
    set(&mut rt, "B4", "third");
    let three = staged(&sheet(&rt).unsent[0]);
    assert_eq!(sheet(&rt).unsent.len(), 1);
    assert!(one.exists() && !two.exists() && three.exists());
    saved(&mut rt, "v1");
    assert_eq!(staged(&sheet(&rt).in_flight[0]), three);

    for _ in 0..3 {
        press_key(&mut rt, Key::Command('z'), CMD);
        wait(&mut rt);
    }
    assert_eq!(*sheet(&rt).file.bytes(), first);
    let last = staged(&sheet(&rt).unsent[0]);
    assert_eq!(std::fs::read(&last).unwrap(), *first);
    press_key(&mut rt, Key::Command('y'), CMD);
    wait(&mut rt);
    assert_eq!(shown(&rt, "B2"), "first");
    assert_eq!(shown(&rt, "B3"), "1");

    // A refused save gives way to the newer one, and giving up removes what was prepared.
    let last = staged(&sheet(&rt).unsent[0]);
    answer(&mut rt, Err("The disk is full."));
    assert!(!three.exists() && last.exists());
    rt.update(|s, _| reload(s));
    assert!(!last.exists());
}

#[test]
fn many_cells_are_added_up_and_shown_as_text_in_the_background() {
    let mut rt = long_text();
    let rows = 60_000_u64;
    choose(&mut rt, "A1:XFD1048576");
    if sheet(&rt).new_summary.is_some() {
        assert_eq!(sheet(&rt).summary, "Adding up…");
    }
    rt.update(|s, _| view_mut(s).unwrap().show_raw(true));
    let start = Instant::now();
    while sheet(&rt).new_summary.is_some() || sheet(&rt).new_raw.is_some() {
        assert!(start.elapsed().as_secs() < 60);
        std::thread::sleep(Duration::from_millis(2));
        settle(&mut rt);
    }
    let sum = rows * (rows - 1) / 2;
    assert!(sheet(&rt).summary.starts_with(&format!("Sum: {sum}")));
    // The list measures its rows in one frame and shows them in the next one.
    rt.frame(1.0);
    assert!(rt.find("csv-raw-line-0").is_some());
}

#[test]
fn files_over_the_old_limit_open_whole_and_ones_over_the_new_limit_say_what_to_do() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let read = |name: &str| {
        let path = root.join(name);
        let roots = std::slice::from_ref(&root);
        load_file_preview_state(roots, "ws", &path, preview_max_bytes(&path))
    };
    let line = format!("{},7\n", "words ".repeat(100));
    let count = 16 * 1024 * 1024 / line.len() + 1;
    std::fs::write(root.join("long.csv"), line.repeat(count)).unwrap();
    let preview = read("long.csv").unwrap();
    let data = preview.spreadsheet.unwrap();
    assert!(!data.is_partial && !data.is_read_only);
    assert_eq!(data.book.sheets[0].rows.len(), count);

    let huge = std::fs::File::create(root.join("huge.xlsx")).unwrap();
    huge.set_len(101 * 1024 * 1024).unwrap();
    let error = read("huge.xlsx").unwrap().error.unwrap();
    assert!(
        error.contains("over 100 MB") && error.contains("Split it"),
        "{error}"
    );
}

fn open(rt: &mut Rt, name: &str) {
    let action = NativeAction::LoadFilePreview {
        workspace_id: "ws".into(),
        path: format!("/ws/{name}"),
    };
    rt.update(move |s, _| s.dispatch(crate::actions::Action::Native(action)));
}

fn read_of(rt: &Rt) -> (String, opening::ReadProgress) {
    let commands = rt.state.services.emitted_native_commands.iter().rev();
    let mut reads = commands.filter_map(|c| match c {
        NativeCommand::ReadFilePreview {
            request_id,
            progress,
            ..
        } => Some((request_id.clone(), progress.clone())),
        _ => None,
    });
    reads.next().expect("a file that is read")
}

fn wait_for_notice(rt: &mut Rt, secs: f64) -> bool {
    rt.update(move |s, tx| {
        s.app_elapsed_secs += secs;
        opening::poll(s, tx);
    });
    let (kit, tokens) = crate::theme::build_kit(false, false, false);
    opening::notice(&rt.state, &kit, &tokens).is_some()
}

#[test]
fn a_file_that_takes_long_shows_a_notice_that_stops_it() {
    let mut rt = workbook(json!([[1]]));
    open(&mut rt, "one.xlsx");
    let (id, one) = read_of(&rt);
    assert!(!wait_for_notice(&mut rt, 0.1), "most files open at once");
    assert!(wait_for_notice(&mut rt, 1.0));

    // Another file takes its place.
    open(&mut rt, "two.xlsx");
    let (second, two) = read_of(&rt);
    assert!(one.0.is_stopped() && !two.0.is_stopped());
    assert!(!wait_for_notice(&mut rt, 0.1));
    assert!(wait_for_notice(&mut rt, 1.0));
    rt.update(|s, _| opening::cancel(s));
    assert!(two.0.is_stopped());
    assert!(!wait_for_notice(&mut rt, 1.0));

    // What a stopped read says does not matter, and the open file stays.
    for request_id in [id, second] {
        rt.update(move |s, _| {
            s.apply_store_event(StoreEvent::FilePreviewLoaded {
                request_id: request_id.clone(),
                workspace_id: "ws".into(),
                path: "/ws/two.xlsx".into(),
                result: Err("Opening was canceled.".into()),
            });
        });
    }
    let open = rt.state.active_file_preview.as_ref().unwrap();
    assert!(open.path == "/ws/book.xlsx" && open.error.is_none());
    assert_eq!(shown(&rt, "A1"), "1");
}
