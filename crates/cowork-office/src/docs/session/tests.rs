//! Editing checked through the text, the caret, and the saved file.

use super::*;
use crate::docs::create::{NewDocument, create};
use crate::docs::read::to_markdown;

fn document(markdown: &str) -> Vec<u8> {
    let spec = NewDocument {
        markdown: Some(markdown.into()),
        ..NewDocument::default()
    };
    create(&spec, EditOptions::default()).unwrap().bytes
}

fn open(markdown: &str) -> Session {
    Session::open(&document(markdown), "Ada Editor").unwrap()
}

fn text(session: &Session) -> String {
    to_markdown(session.docx()).trim().to_owned()
}

fn times(count: usize, mut work: impl FnMut()) {
    (0..count).for_each(|_| work());
}

/// The caret as paragraph number and offset.
fn at(session: &Session) -> (usize, usize) {
    (session.index[&session.focus.block], session.focus.offset)
}

#[test]
fn typing_is_undone_a_word_at_a_time() {
    let mut s = open("One");
    s.go(Motion::Document(Side::Forward), false);
    for c in " two three".chars() {
        s.insert(&c.to_string()).unwrap();
    }
    assert_eq!(text(&s), "One two three");
    assert!(s.dirty());
    s.undo().unwrap();
    assert_eq!(text(&s), "One two");
    s.undo().unwrap();
    assert_eq!(text(&s), "One");
    assert!(!s.dirty() && !s.can_undo());
    s.redo().unwrap();
    s.redo().unwrap();
    assert_eq!(text(&s), "One two three");
    assert_eq!(at(&s), (0, 13));
}

#[test]
fn return_and_backspace_split_and_join() {
    let mut s = open("## Heading\n\nabcd");
    s.go(Motion::Line(Side::Forward), false);
    s.enter().unwrap();
    s.insert("Body").unwrap();
    // The paragraph after a heading is not another heading.
    assert_eq!(text(&s), "## Heading\n\nBody\n\nabcd");
    s.go(Motion::Document(Side::Forward), false);
    times(2, || s.go(Motion::Character(Side::Back), false));
    s.enter().unwrap();
    assert_eq!(text(&s), "## Heading\n\nBody\n\nab\n\ncd");
    assert_eq!(at(&s), (3, 0));
    s.delete(Side::Back, false).unwrap();
    assert_eq!(text(&s), "## Heading\n\nBody\n\nabcd");
    assert_eq!(at(&s), (2, 2));
    s.delete(Side::Back, true).unwrap();
    s.delete(Side::Forward, true).unwrap();
    assert_eq!(text(&s), "## Heading\n\nBody");
}

#[test]
fn a_selection_over_a_table_is_replaced_by_what_is_typed() {
    let mut s = open("before\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\nafter");
    times(3, || s.go(Motion::Character(Side::Forward), false));
    let from = s.focus.clone();
    s.go(Motion::Document(Side::Forward), false);
    times(2, || s.go(Motion::Character(Side::Back), false));
    s.anchor = from;
    assert_eq!(s.selected_text(), "ore\nA\nB\n1\n2\n\naft");
    s.insert("-").unwrap();
    assert_eq!(text(&s), "bef-er");
    s.undo().unwrap();
    assert!(text(&s).contains("| 1 | 2 |"));
}

#[test]
fn deleting_from_cell_to_cell_keeps_the_table() {
    let mut s = open("| A | B |\n|---|---|\n| 1 | 2 |\n\nend");
    s.select_all();
    s.focus = Spot {
        block: s.paras[2].id.clone(),
        offset: 1,
    };
    s.delete_selection().unwrap();
    let table = s.table().unwrap();
    assert_eq!((table.rows, table.columns), (2, 2));
    assert_eq!(s.paras.iter().map(|p| &*p.text).collect::<String>(), "2end");
}

#[test]
fn formatting_applies_to_the_selection_or_to_what_is_typed_next() {
    let mut s = open("one two");
    s.press(0, 0.0, 0.0, 1, false);
    s.go(Motion::Word(Side::Forward), true);
    s.toggle(Toggle::Bold).unwrap();
    assert!(s.look().bold);
    s.go(Motion::Document(Side::Forward), false);
    assert!(!s.look().bold, "only the first word");
    s.undo().unwrap();
    assert!(!s.look().bold);
    s.go(Motion::Document(Side::Forward), false);
    s.toggle(Toggle::Italic).unwrap();
    assert!(s.look().italic);
    s.insert("x").unwrap();
    s.insert("y").unwrap();
    assert_eq!(text(&s), "one twoxy");
    assert!(s.look().italic);
    times(2, || s.go(Motion::Character(Side::Back), false));
    assert!(!s.look().italic);
}

#[test]
fn the_caret_moves_by_lines_and_keeps_its_column() {
    let long = "word ".repeat(60);
    let mut s = open(&format!("{long}\n\nab\n\n{long}"));
    times(9, || s.go(Motion::Character(Side::Forward), false));
    let x = s.caret().unwrap().rect.x;
    let mut last = s.caret().unwrap().rect.y;
    for _ in 0..6 {
        s.go(Motion::Down, false);
        let caret = s.caret().unwrap().rect;
        assert!(caret.y > last, "went down");
        last = caret.y;
    }
    assert_eq!(at(&s).0, 2);
    // Past the short line, the caret is back in its column.
    assert!((s.caret().unwrap().rect.x - x).abs() < 6.0);
    times(6, || s.go(Motion::Up, false));
    assert_eq!(at(&s), (0, 9));
    s.go(Motion::Line(Side::Forward), false);
    let end = s.caret().unwrap().rect;
    assert!(end.x > 300.0, "the end of the line it was on: {end:?}");
    s.go(Motion::Line(Side::Back), false);
    assert_eq!(at(&s), (0, 0));
}

#[test]
fn up_and_down_stay_in_the_column_of_a_table() {
    let mut s = open("top\n\n| A | B | C |\n|---|---|---|\n| 1 | 2 | 3 |\n| 4 | 5 | 6 |\n\nend");
    let middle = s.paras[5].id.clone();
    s.select(&Match {
        block: middle,
        start: 0,
        end: 0,
    });
    assert_eq!(s.text(&s.focus.block), "2");
    s.go(Motion::Down, false);
    assert_eq!(s.text(&s.focus.block), "5");
    s.go(Motion::Down, false);
    // The empty paragraph that keeps the table apart.
    assert_eq!((at(&s).0, s.table()), (10, None));
    s.go(Motion::Down, false);
    assert_eq!(s.text(&s.focus.block), "end");
    times(5, || s.go(Motion::Up, false));
    assert_eq!(s.text(&s.focus.block), "top");
}

#[test]
fn a_click_finds_the_character_under_it() {
    let mut s = open("Some words here\n\n| Left | Right |\n|---|---|\n| a | b |");
    for index in 0..s.paras.len() {
        let para = s.paras[index].clone();
        for offset in 0..=para.text.len() {
            let spot = Spot {
                block: para.id.clone(),
                offset,
            };
            s.focus = spot.clone();
            s.anchor = spot.clone();
            let caret = s.caret().unwrap();
            s.press(
                caret.page,
                caret.rect.x + 0.1,
                caret.rect.y + caret.rect.h / 2.0,
                1,
                false,
            );
            assert_eq!(s.focus, spot);
        }
    }
    let caret = s.caret().unwrap();
    s.press(0, 80.0, 0.0, 2, false);
    assert_eq!(s.selected_text(), "Some");
    s.press(0, 80.0, 0.0, 3, false);
    assert_eq!(s.selected_text(), "Some words here");
    s.press(caret.page, caret.rect.x, caret.rect.y, 1, true);
    assert_eq!(s.selection().len(), 5);
}

#[test]
fn return_ends_a_list_and_tab_changes_its_level() {
    let mut s = open("- a\n- b");
    s.go(Motion::Document(Side::Forward), false);
    s.enter().unwrap();
    s.tab(false).unwrap();
    s.insert("c").unwrap();
    assert_eq!(text(&s), "- a\n- b\n  - c");
    s.enter().unwrap();
    assert_eq!(s.look().list, Some(ListKind::Bullet));
    s.enter().unwrap();
    assert_eq!(s.look().list, None);
    s.toggle_list(ListKind::Number).unwrap();
    s.insert("d").unwrap();
    assert!(text(&s).ends_with("1. d"), "{}", text(&s));
}

#[test]
fn tables_grow_and_shrink_around_the_caret() {
    let mut s = open("x");
    s.go(Motion::Document(Side::Forward), false);
    s.insert_table(2, 2).unwrap();
    for word in ["a", "b", "c", "d", "e"] {
        s.insert(word).unwrap();
        s.tab(false).unwrap();
    }
    let table = s.table().unwrap();
    assert_eq!((table.rows, table.row, table.column), (3, 2, 1));
    s.edit_table(TableEdit::ColumnLeft).unwrap();
    s.insert("new").unwrap();
    assert!(text(&s).contains("| e | new |"), "{}", text(&s));
    s.edit_table(TableEdit::DeleteColumn).unwrap();
    s.edit_table(TableEdit::DeleteRow).unwrap();
    assert_eq!(s.table().unwrap().rows, 2);
    s.edit_table(TableEdit::DeleteTable).unwrap();
    assert_eq!(text(&s), "x");
}

#[test]
fn pasted_lines_become_paragraphs() {
    let mut s = open("ab");
    s.go(Motion::Character(Side::Forward), false);
    s.insert("1\r\n2\n\n3").unwrap();
    assert_eq!(text(&s), "a1\n\n2\n\n3b");
    s.undo().unwrap();
    assert_eq!(text(&s), "ab");
}

#[test]
fn matches_are_selected_and_replaced() {
    let mut s = open("A cat, a Cat.\n\nConcat");
    let found = s.matches("cat");
    assert_eq!(found.len(), 3);
    assert_eq!(s.match_rects(&found[2]).len(), 1);
    s.replace(&found[1], "dog").unwrap();
    assert_eq!(text(&s), "A cat, a dog.\n\nConcat");
    assert_eq!(s.replace_all("cat", "x").unwrap(), 2);
    assert_eq!(text(&s), "A x, a dog.\n\nConx");
}

#[test]
fn comments_mark_the_text_they_are_about() {
    let mut s = open("one two three");
    s.press(0, 0.0, 0.0, 1, false);
    s.go(Motion::Word(Side::Forward), true);
    s.comment("Really?").unwrap();
    let comment = s.comments().remove(0);
    assert_eq!((&*comment.quote, &*comment.author), ("one", "Ada Editor"));
    assert_eq!(s.comment_rects().len(), 1);
    s.reply(&comment.id, "Yes").unwrap();
    s.resolve(&comment.id, true).unwrap();
    assert!(s.comments()[0].resolved);
    s.delete_comment(&comment.id).unwrap();
    assert!(s.comments().is_empty());
}

#[test]
fn a_paste_keeps_the_look_of_copied_text() {
    let mut s = open("Some **bold** and [linked](https://example.com) words.\n\nEnd");
    s.go(Motion::Line(Side::Forward), true);
    let clip = s.copy().unwrap();
    assert_eq!(clip.text(), "Some bold and linked words.");
    s.go(Motion::Document(Side::Forward), false);
    s.insert(": ").unwrap();
    s.paste(&clip).unwrap();
    let line = "Some bold and linked words.";
    assert_eq!(text(&s), format!("{line}\n\nEnd: {line}"));
    let mut look = |words: &str| {
        let found = s.matches(words).pop().unwrap();
        s.select(&found);
        s.look()
    };
    assert!(look("bold").bold && !look("Some").bold && !look("words").bold);
    assert_eq!(look("linked").link.as_deref(), Some("https://example.com"));
    assert_eq!(look("words").link, None);
    s.undo().unwrap();
    assert_eq!(text(&s), format!("{line}\n\nEnd:"));
}

#[test]
fn whole_paragraphs_are_pasted_with_their_style_and_list() {
    let source = "## Heading\n\n- one\n- two\n\nLast";
    let mut s = open(source);
    s.go(Motion::Down, false);
    s.go(Motion::Down, false);
    s.go(Motion::Line(Side::Forward), false);
    s.go(Motion::Document(Side::Back), true);
    let clip = s.cut().unwrap().unwrap();
    assert_eq!(clip.text(), "Heading\none\ntwo");
    s.go(Motion::Document(Side::Forward), false);
    s.enter().unwrap();
    s.paste(&clip).unwrap();
    assert!(
        text(&s).ends_with("Last\n\n## Heading\n\n- one\n- two"),
        "{}",
        text(&s)
    );
}

#[test]
fn tracked_edits_can_be_rejected() {
    let mut s = open("one two\n\nthree");
    s.set_tracking(true).unwrap();
    s.go(Motion::Word(Side::Forward), true);
    s.insert("1").unwrap();
    s.insert("!").unwrap();
    assert_eq!(text(&s), "1! two\n\nthree");
    let page = s.placed().pages[0].page.text();
    let (old, new) = (page.find("one"), page.find("1!"));
    assert!(
        old.is_some() && old < new,
        "new text goes after the text it replaces: {page}"
    );
    s.settle_changes(false, Vec::new()).unwrap();
    assert_eq!(text(&s), "one two\n\nthree");
}

#[test]
fn one_tracked_replacement_is_settled_and_the_others_stay() {
    let mut s = open("one two three");
    s.set_tracking(true).unwrap();
    for (old, new) in [("one", "1"), ("three", "3")] {
        let found = s.matches(old)[0].clone();
        s.replace(&found, new).unwrap();
    }
    let changes = s.changes();
    let joined: Vec<bool> = changes.iter().map(|c| c.joined).collect();
    assert_eq!(joined, [false, true, false, true], "{changes:?}");
    let spot = s.change_spot(&changes[3]).unwrap();
    assert_eq!((spot.start, spot.end), (6, 7), "the 3 in \"1 two 3\"");

    let ids = |of: &[Tracked]| of.iter().map(|c| c.id.clone()).collect();
    s.settle_changes(false, ids(&changes[2..])).unwrap();
    assert_eq!(text(&s), "1 two three");
    s.settle_changes(true, ids(&changes[..2])).unwrap();
    assert!(s.changes().is_empty());
    s.undo().unwrap();
    s.undo().unwrap();
    assert_eq!(s.changes(), changes);
}

#[test]
fn saving_writes_what_is_shown() {
    let mut s = open("one");
    s.insert("zero ").unwrap();
    let revision = s.revision();
    let bytes = save(s.snapshot()).unwrap();
    s.mark_saved(revision);
    assert!(!s.dirty());
    s.undo().unwrap();
    assert!(s.dirty());
    assert_eq!(to_markdown(&Docx::open(&bytes).unwrap()).trim(), "zero one");
}

/// Edits in any order must keep the caret in the document, never panic, and undo to the start.
#[test]
fn random_edits_can_all_be_undone() {
    let start = "# Title\n\nSome **bold** text with a [link](https://example.com).\n\n1. first\n2. second\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\nLast \u{1F469}\u{200D}\u{1F4BB} line";
    let bytes = document(start);
    let mut random = 0x9e37_79b9_u32;
    let mut next = |below: usize| {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random as usize % below
    };
    for round in 0..12 {
        let mut s = Session::open(&bytes, "Ada").unwrap();
        let before = text(&s);
        if round % 3 == 2 {
            s.set_tracking(true).unwrap();
        }
        for _ in 0..120 {
            let side = [Side::Back, Side::Forward][next(2)];
            let done = match next(20) {
                0 => s.enter(),
                1 | 2 => s.delete(side, next(2) == 0),
                3 => s.tab(next(2) == 0),
                4 => s.toggle([Toggle::Bold, Toggle::Italic, Toggle::Strike][next(3)]),
                5 => s.toggle_list([ListKind::Bullet, ListKind::Number][next(2)]),
                6 => s.set_style(["Title", "heading 2", "Normal", "Quote"][next(4)]),
                7 => s.insert_table(1 + next(3), 1 + next(3)),
                8 => s.insert("a\nb c"),
                9 => s.insert_page_break(),
                10 | 11 => {
                    let edits = [
                        TableEdit::RowAbove,
                        TableEdit::RowBelow,
                        TableEdit::ColumnLeft,
                        TableEdit::ColumnRight,
                        TableEdit::DeleteRow,
                        TableEdit::DeleteColumn,
                        TableEdit::DeleteTable,
                    ];
                    s.edit_table(edits[next(7)])
                }
                12 | 13 => s.insert(["word", " ", "\u{e9}", "\t"][next(4)]),
                14 => s.line_break(),
                15 => {
                    s.press(0, next(600) as f32, next(700) as f32, 1, next(2) == 0);
                    Ok(())
                }
                _ => {
                    let motions = [
                        Motion::Character(side),
                        Motion::Word(side),
                        Motion::Line(side),
                        Motion::Paragraph(side),
                        Motion::Up,
                        Motion::Down,
                    ];
                    s.go(motions[next(6)], next(3) == 0);
                    Ok(())
                }
            };
            // An edit may be refused, but the document must still be whole.
            drop(done);
            assert!(s.index.contains_key(&s.focus.block));
            assert!(s.text(&s.focus.block).is_char_boundary(s.focus.offset));
            assert!(s.caret().is_some(), "{:?}", s.focus);
        }
        save(s.snapshot()).unwrap();
        while s.undo().unwrap() {}
        assert_eq!(text(&s), before);
        assert!(!s.dirty());
    }
}
