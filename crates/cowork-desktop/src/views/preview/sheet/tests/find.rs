//! Finding and replacing text in the sheet.

use super::*;

fn count(rt: &Rt) -> String {
    let v = sheet(rt);
    v.find.as_ref().unwrap().count(v.cursor)
}

#[test]
fn the_find_bar_goes_through_matches_and_replaces_them() {
    let mut rt = workbook(json!([
        ["Plum jam", 1],
        ["Tea", 2],
        ["JAM jar", 21],
        [null, "=B1*21"],
        ["jam", 3]
    ]));
    rt.update(|_, tx| tx.focus(INPUT, false));
    key(&mut rt, Key::Command('f'), CMD);
    write_text(&mut rt, "jam");
    assert_eq!(
        (count(&rt).as_str(), chosen(&rt).as_str()),
        ("1 of 3", "A1")
    );
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(
        (count(&rt).as_str(), chosen(&rt).as_str()),
        ("2 of 3", "A3")
    );
    key(&mut rt, Key::Enter, SHIFT);
    key(&mut rt, Key::Enter, SHIFT);
    assert_eq!(
        (count(&rt).as_str(), chosen(&rt).as_str()),
        ("3 of 3", "A5")
    );

    // Replacing goes on to the next match, around the end of the sheet.
    let field = rt.find("sheet-replace-with").unwrap();
    drag(&mut rt, field, field);
    write_text(&mut rt, "jam 2");
    let one = rt.find("sheet-replace").unwrap();
    drag(&mut rt, one, one);
    assert_eq!(input(&rt, "A5"), "jam 2");
    assert_eq!(
        (count(&rt).as_str(), chosen(&rt).as_str()),
        ("1 of 3", "A1")
    );
    let all = rt.find("sheet-replace-all").unwrap();
    drag(&mut rt, all, all);
    assert_eq!(input(&rt, "A3"), "jam 2 jar");
    assert_eq!(input(&rt, "A5"), "jam 2 2");
    assert_eq!(sheet(&rt).undo.len(), 2);

    // Numbers and formulas are found by what they show.
    let field = rt.find("sheet-find").unwrap();
    drag(&mut rt, field, field);
    key(&mut rt, Key::Command('a'), CMD);
    write_text(&mut rt, "21");
    assert_eq!(count(&rt), "1 of 2");
    write_text(&mut rt, "7");
    assert_eq!(count(&rt), "No matches");
    assert!(rt.find("sheet-find-bar").is_some());
    key(&mut rt, Key::Escape, NONE);
    assert!(sheet(&rt).find.is_none() && rt.find("sheet-find-bar").is_none());
    // The keys belong to the cells again.
    click(&mut rt, "A2");
    write_text(&mut rt, "x");
    assert_eq!(sheet(&rt).input.text, "x");
}

#[test]
fn a_large_sheet_is_searched_in_the_background() {
    let rows: Vec<Value> = (0..25_000).map(|i| json!([format!("row {i}")])).collect();
    let mut rt = workbook(json!(rows));
    rt.state.services.poll_waker = Some(Arc::new(|| {}));
    rt.update(|_, tx| tx.focus(INPUT, false));
    key(&mut rt, Key::Command('f'), CMD);
    // Each key starts over, and only the last search counts.
    type_ahead(&mut rt, "row 24999");
    assert_eq!(count(&rt), "Searching…");
    let start = Instant::now();
    while sheet(&rt).find.as_ref().unwrap().is_searching() {
        assert!(start.elapsed().as_secs() < 60);
        std::thread::sleep(Duration::from_millis(2));
        settle(&mut rt);
    }
    assert_eq!(
        (count(&rt).as_str(), chosen(&rt).as_str()),
        ("1 of 1", "A25000")
    );
    // A change to the sheet searches again without moving.
    edit(
        &mut rt,
        json!({"op": "set", "range": "Data!B1", "value": "row 24999"}),
    );
    wait(&mut rt);
    let start = Instant::now();
    while sheet(&rt).find.as_ref().unwrap().is_searching() {
        assert!(start.elapsed().as_secs() < 60);
        settle(&mut rt);
    }
    assert_eq!(
        (count(&rt).as_str(), chosen(&rt).as_str()),
        ("2 of 2", "A25000")
    );
}
