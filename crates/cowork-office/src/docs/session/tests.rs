//! Editing checked through the text, the caret, and the saved file.

use super::*;
use crate::docs::create::{NewDocument, create};
use crate::docs::edit::tests::{articles, body_xml, field_mark, ids, para, run, with_body, words};
use crate::docs::read::to_markdown;
use serde_json::json;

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

/// After an edit only what changed is read and laid out. That must give what the whole gives.
fn assert_up_to_date(session: &Session) {
    let kept = &session.reading.content;
    let fresh = session.docx().content();
    assert_eq!(format!("{:?}", kept.blocks), format!("{:?}", fresh.blocks));
    for (kept, fresh) in [
        (&kept.footnotes, &fresh.footnotes),
        (&kept.endnotes, &fresh.endnotes),
    ] {
        assert_eq!(kept.len(), fresh.len());
        for (id, blocks) in fresh.iter() {
            assert_eq!(format!("{:?}", kept[id]), format!("{blocks:?}"));
        }
    }
    let options = Options {
        show_changes: session.show_changes,
        places: true,
        ..Options::default()
    };
    let pages = Pages::all(session.docx(), options);
    assert_eq!(session.pages().len(), pages.len());
    for i in 0..pages.len() {
        let page = |pages: &Pages| format!("{:?}", pages.page(i));
        assert_eq!(page(session.pages()), page(&pages), "page {i}");
    }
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
    assert_eq!(s.selection_on(0).len(), 5);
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
    assert_eq!(s.comments_on(0).len(), 1);
    s.reply(&comment.id, "Yes").unwrap();
    s.resolve(&comment.id, true).unwrap();
    assert!(s.comments()[0].resolved);
    s.delete_comment(&comment.id).unwrap();
    assert!(s.comments().is_empty());
}

/// Comments and fields that begin in one paragraph and end in another, and numbers, all depend on
/// paragraphs that an edit did not touch.
#[test]
fn an_edit_reaches_the_paragraphs_that_depend_on_it() {
    let mark = |what: &str| format!(r#"<w:comment{what} w:id="7"/>"#);
    let code = r#"<w:r><w:instrText xml:space="preserve"> HYPERLINK "https://example.com" </w:instrText></w:r>"#;
    let inner = [
        para(&(mark("RangeStart") + &words("one"))),
        para(&(field_mark("begin") + code + &field_mark("separate") + &words("two"))),
        para(&words("three")),
        para(&(words("four") + &field_mark("end") + &mark("RangeEnd"))),
        para(&words("five")),
    ]
    .concat();
    let mut s = Session::open(&with_body(&document("x"), &inner), "Ada").unwrap();
    let comments = |s: &Session| s.paras.iter().filter(|p| !p.comments.is_empty()).count();
    assert_eq!(comments(&s), 4);
    // The paragraph with the start of the field goes, then the one with the start of the comment.
    for left in [3, 0] {
        let from = place(&s, usize::from(left == 3), 0);
        s.anchor = from.clone();
        s.focus = Spot {
            offset: s.text(&from.block).len(),
            ..from
        };
        s.moved();
        s.delete(Side::Back, false).unwrap();
        s.delete(Side::Forward, false).unwrap();
        assert_up_to_date(&s);
        assert!(comments(&s) >= left);
    }
    s.select_all();
    s.toggle_list(ListKind::Number).unwrap();
    assert_up_to_date(&s);
    let last = |s: &Session| s.paras.last().unwrap().label.clone().unwrap().text;
    let before = last(&s);
    s.go(Motion::Document(Side::Back), false);
    s.go(Motion::Line(Side::Forward), false);
    s.enter().unwrap();
    s.insert("new").unwrap();
    assert_up_to_date(&s);
    assert_ne!(last(&s), before);
    while s.undo().unwrap() {
        assert_up_to_date(&s);
    }
    assert_eq!(comments(&s), 4);
}

fn long(paras: usize) -> String {
    (0..paras)
        .map(|i| format!("Paragraph {i} has a few words about the plan for this quarter.\n\n"))
        .collect()
}

/// The first pages of a long document do not wait for the others.
#[test]
fn pages_of_a_long_document_arrive_later() {
    let docx = Docx::open(&document(&long(2500))).unwrap();
    let cache = Arc::default();
    let content = docx.content();
    let lay = |least, cancel| {
        let limits = Limits {
            until: Some(Instant::now()),
            least,
            cancel,
        };
        Pages::lay_out(&docx, &content, Options::default(), &cache, limits)
    };
    let some = lay(5, None);
    let all = Pages::all(&docx, Options::default());
    assert!(!some.is_complete() && all.is_complete());
    assert!((5..20).contains(&some.len()), "{}", some.len());
    for i in 0..some.done() {
        let page = |pages: &Pages| format!("{:?}", pages.page(i));
        assert_eq!(page(&some), page(&all), "page {i}");
    }
    assert!(lay(usize::MAX, None).is_complete());
    let stopped = std::sync::atomic::AtomicBool::new(true);
    assert!(!lay(usize::MAX, Some(&stopped)).is_complete());
}

#[test]
fn an_edit_keeps_later_pages_until_new_ones_are_there() {
    let mut s = open(&long(2500));
    s.finish_pages();
    assert!(s.pages().is_complete());
    let count = s.pages().len();
    assert!(count > 60);
    let (send, news) = std::sync::mpsc::channel();
    s.set_waker(Some(Arc::new(move || send.send(()).unwrap())));
    for text in ["a", "b\n", "c"] {
        s.insert(text).unwrap();
        // Whatever is not laid out again yet is still there as it was.
        assert!(s.pages().len().abs_diff(count) <= 1);
        assert!(s.pages().page(count - 2).is_some());
    }
    s.go(Motion::Document(Side::Forward), false);
    while !s.pages().is_complete() {
        news.recv_timeout(std::time::Duration::from_secs(60))
            .unwrap();
        s.take_pages();
    }
    assert_eq!(s.caret().unwrap().page, s.pages().len() - 1);
    assert_up_to_date(&s);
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
    let page = s.pages().page(0).unwrap().page.text();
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
            assert_up_to_date(&s);
        }
        save(s.snapshot()).unwrap();
        while s.undo().unwrap() {
            assert_up_to_date(&s);
        }
        assert_eq!(text(&s), before);
        assert!(!s.dirty());
    }
}

fn place(session: &Session, para: usize, offset: usize) -> Spot {
    Spot {
        block: session.paras[para].id.clone(),
        offset,
    }
}

fn select(session: &mut Session, from: (usize, usize), to: (usize, usize)) {
    session.anchor = place(session, from.0, from.1);
    session.focus = place(session, to.0, to.1);
    session.moved();
}

/// The body as it would be saved.
fn body(session: &Session) -> String {
    body_xml(&save(session.snapshot()).unwrap())
}

/// A document with most of what a body can hold.
fn rich() -> Vec<u8> {
    let bytes = document(
        "# Title\n\nSome **bold** and [linked](https://example.com) words\n\nsee here\n\n1. First\n   1. Sub\n2. Second\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\nWide \u{1F469}\u{200D}\u{1F4BB} text",
    );
    let b = ids(&bytes);
    let edited = run(
        &bytes,
        json!([
            {"op": "add_footnote", "block": b[2], "find": "see", "text": "The note."},
            {"op": "add_comment", "block": b[2], "find": "here", "text": "Where?"},
            {"op": "reply_comment", "comment": "0", "text": "There."},
            {"op": "resolve_comment", "comment": "0"},
            {"op": "insert", "after": b[7], "blocks": [{"type": "section_break", "page": {"orientation": "landscape"}}]},
            {"op": "insert", "after": b[2], "blocks": [{"type": "image", "path": "dot.png", "alt": "Dot"}]},
        ]),
    );
    let xml = body_xml(&edited.bytes);
    let inner = &xml[xml.find('>').unwrap() + 1..xml.rfind("<w:sectPr").unwrap()];
    let page = [
        words("Page "),
        field_mark("begin"),
        r#"<w:r><w:instrText xml:space="preserve"> PAGE </w:instrText></w:r>"#.into(),
        field_mark("separate"),
        words("12"),
        field_mark("end"),
        r#"<w:bookmarkStart w:id="70" w:name="mark"/>"#.into(),
        words(" of many"),
        r#"<w:bookmarkEnd w:id="70"/>"#.into(),
    ];
    let page = para(&page.concat());
    let control = para(&words("in a control"));
    let control = format!("<w:sdt><w:sdtPr/><w:sdtContent>{control}</w:sdtContent></w:sdt>");
    let last = para(&words("Last one"));
    with_body(&edited.bytes, &format!("{inner}{page}{control}{last}"))
}

#[test]
fn a_cut_and_paste_brings_everything_back() {
    let bytes = rich();
    let threads = |s: &Session| -> Vec<_> {
        let all = s.comments().into_iter();
        all.map(|c| (c.id, c.parent, c.text, c.resolved)).collect()
    };
    for tracked in [false, true] {
        let mut s = Session::open(&bytes, "Ada").unwrap();
        s.set_tracking(tracked).unwrap();
        let (before, shown, comments) = (body(&s), text(&s), threads(&s));
        let end = s.paras.iter().position(|p| p.text.starts_with("Wide"));
        let end = end.unwrap();
        select(&mut s, (1, 0), (end, 4));
        let clip = s.cut().unwrap().unwrap();
        let cut = body(&s);
        s.undo().unwrap();
        assert_eq!(body(&s), before);
        s.redo().unwrap();
        assert_eq!(body(&s), cut);
        s.paste(&clip).unwrap();
        if tracked {
            s.settle_changes(true, Vec::new()).unwrap();
        }
        assert_eq!(text(&s), shown);
        let now = Docx::open(&save(s.snapshot()).unwrap()).unwrap();
        let xml = now.xml(&now.main).outer(now.body());
        for tag in [
            "<w:drawing",
            "<w:footnoteReference",
            "<w:tbl>",
            "<w:hyperlink",
            "<w:sectPr",
        ] {
            let count = |xml: &str| xml.matches(tag).count();
            assert_eq!(count(&xml), count(&before), "{tag} tracked {tracked}");
        }
        assert_eq!(threads(&s), comments);
        // With tracking on, a comment stays with the text it was on.
        let quote = if tracked { "" } else { "here" };
        assert_eq!(s.comments()[0].quote, quote);
        // Another paste has a note and a picture of its own.
        s.paste(&clip).unwrap();
        save(s.snapshot()).unwrap();
        assert_eq!(body(&s).matches("<w:footnoteReference").count(), 2);
    }
}

#[test]
fn a_picture_alone_can_be_cut_and_pasted() {
    let mut s = Session::open(&rich(), "Ada").unwrap();
    let pictures = |s: &Session| body(s).matches("<w:drawing").count();
    let at = s.paras.iter().position(|p| p.text == "\u{fffc}").unwrap();
    select(&mut s, (at, 0), (at, 3));
    let clip = s.cut().unwrap().unwrap();
    assert!(
        !clip.text().is_empty(),
        "the clipboard has to hold something"
    );
    assert_eq!(pictures(&s), 0);
    s.go(Motion::Document(Side::Forward), false);
    s.paste(&clip).unwrap();
    assert_eq!(pictures(&s), 1);
    assert_eq!(s.paragraph(), "Last one\u{fffc}");
}

#[test]
fn enter_and_backspace_leave_no_tracked_change() {
    let inner = [para(&words("Hello world")), para(&words("last"))].concat();
    let mut s = Session::open(&with_body(&document("x"), &inner), "Ada").unwrap();
    s.set_tracking(true).unwrap();
    select(&mut s, (0, 6), (0, 6));
    s.enter().unwrap();
    s.delete(Side::Back, false).unwrap();
    assert!(s.changes().is_empty());
    assert_eq!(text(&s), "Hello world\n\nlast");
}

#[test]
fn a_selection_over_a_section_break_or_a_tracked_table_can_be_deleted() {
    let bytes = document("one\n\ntwo\n\nthree");
    let b = ids(&bytes);
    let wide = json!([{"op": "insert", "after": b[0], "blocks": [{"type": "section_break", "page": {"orientation": "landscape"}}]}]);
    let bytes = run(&bytes, wide).bytes;
    for tracked in [false, true] {
        let mut s = Session::open(&bytes, "Ada").unwrap();
        s.set_tracking(tracked).unwrap();
        assert_eq!(s.docx().sections().len(), 2);
        let two = s.paras.iter().position(|p| p.text == "two").unwrap();
        select(&mut s, (0, 1), (two, 2));
        s.insert("-").unwrap();
        if tracked {
            s.settle_changes(true, Vec::new()).unwrap();
        }
        assert_eq!(text(&s), "o-o\n\nthree");
        assert_eq!(s.docx().sections().len(), 1);
    }

    let mut s = open("before\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\nafter");
    let before = text(&s);
    s.set_tracking(true).unwrap();
    s.select_all();
    s.insert("new").unwrap();
    s.settle_changes(false, Vec::new()).unwrap();
    assert_eq!(text(&s), before);
    s.undo().unwrap();
    s.settle_changes(true, Vec::new()).unwrap();
    assert_eq!(text(&s), "new");
}

#[test]
fn a_table_stays_editable_without_its_first_row() {
    let mut s = open("| A | B |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n\nend");
    s.edit_table(TableEdit::DeleteRow).unwrap();
    s.edit_table(TableEdit::DeleteColumn).unwrap();
    s.edit_table(TableEdit::RowBelow).unwrap();
    assert_eq!(s.table().map(|t| (t.rows, t.columns)), Some((3, 1)));
    s.edit_table(TableEdit::DeleteTable).unwrap();
    assert_eq!(text(&s), "end");
}

#[test]
fn tab_changes_only_the_level_of_a_list_item() {
    let mut s = Session::open(&articles(), "Ada").unwrap();
    let labels = |s: &Session| -> Vec<Option<String>> {
        let labels = s.paras.iter().map(|p| p.label.as_ref());
        labels.map(|l| l.map(|l| l.text.clone())).collect()
    };
    let before = labels(&s);
    assert_eq!(before[3].as_deref(), Some("Article 2"));
    select(&mut s, (3, 0), (3, 0));
    s.tab(false).unwrap();
    assert_ne!(labels(&s)[3], before[3]);
    assert_eq!(s.paras[3].props.num_id, s.paras[0].props.num_id);
    s.tab(true).unwrap();
    assert_eq!(labels(&s), before);
}

#[test]
fn replace_all_changes_what_the_search_shows() {
    let bytes = document("cat one\n\ncat two");
    let header = json!([{"op": "set_header", "content": {"left": "cat header"}}]);
    let mut s = Session::open(&run(&bytes, header).bytes, "Ada").unwrap();
    assert_eq!(s.matches("cat").len(), 2);
    assert_eq!(s.replace_all("cat", "dog").unwrap(), 2);
    assert_eq!(text(&s), "dog one\n\ndog two");
    let part = s.docx().sections()[0]
        .headers
        .values()
        .next()
        .unwrap()
        .clone();
    let header = s.docx().xml(&part);
    assert!(header.outer(header.root()).contains("cat header"));
}

/// The text that is left when every tracked change is accepted.
fn accepted(session: &Session) -> Vec<String> {
    let xml = session.docx().xml(&session.docx().main);
    let in_gone_row = |p: &Para| {
        let mut rows = xml.ancestors(p.node).filter(|n| xml.is(*n, "tr"));
        rows.any(|r| xml.path(r, &["trPr", "del"]).is_some())
    };
    let (mut out, mut line) = (Vec::new(), String::new());
    let mut place = None;
    for para in session.paras.iter().filter(|p| !in_gone_row(p)) {
        // Text does not join text in a table after it.
        let here = xml.parent(para.node);
        if std::mem::replace(&mut place, here) != here && !line.is_empty() {
            out.push(std::mem::take(&mut line));
        }
        line += &para.text;
        if para.mark_change.as_ref().is_none_or(|c| c.insertion) {
            out.push(std::mem::take(&mut line));
        }
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

/// After any tracked edits, rejecting them all gives back the original, and accepting them all
/// gives what was on screen.
#[test]
fn random_tracked_edits_can_all_be_rejected_or_accepted() {
    let bytes = rich();
    let shape = |s: &Session| {
        let paras = s.paras.iter().map(|p| (p.text.clone(), p.props.clone()));
        let xml = body(s);
        let count = |tag: &str| xml.matches(tag).count();
        let counts = ["<w:tbl>", "<w:tr>", "<w:sectPr", "<w:drawing", "<w:fldChar"].map(count);
        (paras.collect::<Vec<_>>(), counts)
    };
    let mut random = 0x2545_f491_u32;
    let mut next = |below: usize| {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random as usize % below
    };
    let mut other = Session::open(&bytes, "Ada").unwrap();
    other.select_all();
    let mut foreign = vec![other.copy().unwrap()];
    for (from, to) in [((0, 1), (1, 3)), ((2, 0), (4, 2))] {
        select(&mut other, from, to);
        foreign.push(other.copy().unwrap());
    }
    let pages = [
        "<p>some <b>words</b></p>",
        "<h1>One</h1><ol><li>two</li><li>three</li></ol>",
        "<table border=1><tr><td rowspan=2>1</td><td>2</td></tr><tr><td>3</td></tr></table>",
        "<p>a</p><hr><table><tr><td>b</td></tr></table><p>c</p>",
    ]
    .map(crate::html::read);
    let rounds = std::env::var("ROUNDS").map_or(150, |r| r.parse().unwrap());
    for round in 0..rounds {
        let mut s = Session::open(&bytes, "Ada").unwrap();
        let original = shape(&s);
        s.set_tracking(true).unwrap();
        let mut clip = None;
        let mut steps = Vec::new();
        for _ in 0..1 + round % 6 {
            let first = next(s.paras.len());
            let mut spot = |para: usize| {
                let offset = next(s.paras[para].text.len() + 1);
                let mut spot = place(&s, para, offset);
                spot.offset = s.snap(&spot);
                spot
            };
            let from = spot(first);
            let to = spot(s.index[&from.block]);
            (s.anchor, s.focus) = (from, to);
            if next(3) == 0 {
                let para = next(s.paras.len());
                let offset = next(s.paras[para].text.len() + 1);
                s.focus = place(&s, para, offset);
                s.focus.offset = s.snap(&s.focus);
            }
            s.moved();
            let side = [Side::Back, Side::Forward][next(2)];
            let step = next(12);
            steps.push((step, s.range()));
            let done = match step {
                0 | 1 => s.insert("Q"),
                2 => s.insert("x\ny\nz"),
                3 => s.enter(),
                4 | 5 => s.delete(side, next(2) == 0),
                6 => s.toggle(Toggle::Bold),
                7 => s.set_style("Heading 2"),
                8 => s.cut().map(|c| clip = c.or(clip.take())),
                9 => s.paste_rich(&pages[next(pages.len())]).map(drop),
                10 => s.paste(&foreign[next(foreign.len())]).map(drop),
                _ => clip.as_ref().map_or(Ok(()), |c| s.paste(c).map(drop)),
            };
            drop(done);
            assert_up_to_date(&s);
        }
        if s.changes().is_empty() {
            continue;
        }
        let edited = accepted(&s);
        s.settle_changes(false, Vec::new()).unwrap();
        assert_eq!(shape(&s), original, "reject {steps:?}");
        s.undo().unwrap();
        s.settle_changes(true, Vec::new()).unwrap();
        let now: Vec<String> = s.paras.iter().map(|p| p.text.clone()).collect();
        assert_eq!(now, edited, "accept {steps:?}");
        assert!(s.changes().is_empty());
    }
}

#[test]
fn blocks_go_where_the_caret_is() {
    for (offset, above, below) in [(0, "", "abcd"), (2, "ab", "cd"), (4, "abcd", "")] {
        let mut s = open("abcd");
        times(offset, || s.go(Motion::Character(Side::Forward), false));
        s.insert_table(1, 1).unwrap();
        let shown = text(&s);
        let (first, last) = (shown.find('|').unwrap(), shown.rfind('|').unwrap());
        assert_eq!(shown[..first].trim(), above, "{shown}");
        assert_eq!(shown[last + 1..].trim(), below, "{shown}");
    }
    let mut s = open("abcd");
    s.insert_page_break().unwrap();
    s.insert("x").unwrap();
    assert!(text(&s).ends_with("xabcd"), "{}", text(&s));
    let mut s = open("abcd");
    times(2, || s.go(Motion::Character(Side::Forward), false));
    s.insert_page_break().unwrap();
    s.insert("x").unwrap();
    assert!(
        text(&s).starts_with("ab\n") && text(&s).ends_with("\nxcd"),
        "{}",
        text(&s)
    );
}

#[test]
fn a_newer_file_takes_over_and_can_be_undone() {
    let mut s = open("One\n\nTwo\n\nThree");
    s.insert("x").unwrap();
    s.mark_saved(s.revision());
    let two = place(&s, 1, 2);
    s.focus = two.clone();
    s.anchor = two;
    let seen = s.revision();
    s.renew(open("New\n\nOne\n\nTwo\n\nThree!")).unwrap();
    assert!(!s.dirty() && s.revision() != seen);
    assert!(text(&s).contains("New") && text(&s).contains("Three!"));
    s.insert("y").unwrap();
    assert!(s.dirty());
    s.undo().unwrap();
    assert!(!s.dirty() && text(&s).contains("New"));
    s.undo().unwrap();
    assert!(s.dirty() && text(&s).starts_with("xOne") && !text(&s).contains("New"));
    assert_eq!(s.paragraph(), "Two");
    s.redo().unwrap();
    assert!(!s.dirty() && text(&s).contains("New"));

    // The caret stays in its paragraph when others are added above it.
    let mut s = open("One\n\nTwo\n\nThree");
    let two = place(&s, 1, 2);
    s.focus = two.clone();
    s.anchor = two;
    s.renew(open("New\n\nOne\n\nTwo\n\nThree")).unwrap();
    assert_eq!((s.paragraph(), s.focus.offset), ("Two", 2));
}
