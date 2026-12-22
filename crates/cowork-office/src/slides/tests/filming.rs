//! Bookmarks, captions, and what is cut off of video and sound, also when the file is outside.

use super::*;
use crate::slides::motion::captions;
use crate::slides::xml::snippet;

/// A sound of five seconds.
fn sound() -> Vec<u8> {
    let mut out = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
    out.extend(16u32.to_le_bytes());
    out.extend([1, 0, 1, 0]);
    out.extend(8000u32.to_le_bytes());
    out.extend(16_000u32.to_le_bytes());
    out.extend([2, 0, 16, 0]);
    out.extend(b"data");
    out.extend(80_000u32.to_le_bytes());
    out.resize(out.len() + 80_000, 0);
    out
}

fn run(mut deck: Deck, operations: Value) -> (Deck, Vec<Value>) {
    let files = Files::from([("talk.wav".to_owned(), sound())]);
    let done = deck.edit(operations.as_array().unwrap(), &files).unwrap();
    let deck = Deck::open(&deck.save().unwrap()).unwrap();
    assert_sound(&deck);
    (deck, done)
}

/// A slide with a box and a sound that has two bookmarks. Returns both shapes.
fn marked() -> (Deck, String, String) {
    let deck = build(json!([{ "title": "Plan" }]));
    let (deck, done) = run(
        deck,
        json!([
            { "op": "add_shape", "slide": 1, "x": 100, "y": 100, "width": 60, "height": 40, "fill": "accent1" },
            { "op": "add_media", "slide": 1, "path": "talk.wav", "bookmarks": [{ "name": "Second", "time": 3 }, { "time": 1.5 }] },
        ]),
    );
    let id = |i: usize| done[i]["shape"].as_str().unwrap().to_owned();
    (deck, id(0), id(1))
}

fn xml(deck: &Deck, position: usize) -> String {
    let part = deck.slides().unwrap()[position - 1].part.clone();
    deck.package.xml(&part).unwrap().to_xml()
}

#[test]
fn a_bookmark_starts_an_animation() {
    let (deck, shape, media) = marked();
    assert_eq!(
        slide(&deck, 1)["media"][0]["bookmarks"],
        json!([{ "name": "Bookmark 2", "time": 1.5 }, { "name": "Second", "time": 3.0 }])
    );
    let (mut deck, _) = run(
        deck,
        json!([
            { "op": "add_animation", "slide": 1, "shape": shape, "effect": "fade", "trigger": media, "bookmark": "Second" },
            { "op": "add_animation", "slide": 1, "shape": shape, "effect": "spin" },
        ]),
    );
    let animations = |deck: &Deck| slide(deck, 1)["animations"].clone();
    let all = animations(&deck);
    assert_eq!(
        (&all[0]["effect"], all[0].get("trigger")),
        (&json!("spin"), None)
    );
    let own = |all: &Value| {
        let all = all.as_array().unwrap();
        all.iter().find(|a| a["effect"] == "fade").unwrap().clone()
    };
    assert_eq!(
        (&own(&all)["trigger"], &own(&all)["bookmark"]),
        (&json!(media), &json!("Second"))
    );
    // Older programs get a form without it, which still has the rest.
    let written = xml(&deck, 1);
    let (new, plain) = written.split_once("<mc:Fallback>").unwrap();
    assert!(new.contains("bmkTgt") && new.contains("Requires=\"p14\""));
    assert!(plain.contains("<p:timing") && !plain.contains("p14:"));
    assert!(plain.contains("presetID=\"8\"") && !plain.contains("presetID=\"10\""));

    // The bookmark has to stay, and one that is not there starts nothing.
    fails(
        &mut deck,
        json!([{ "op": "set_media", "slide": 1, "shape": media, "bookmarks": [] }]),
    );
    fails(
        &mut deck,
        json!([{ "op": "add_animation", "slide": 1, "shape": shape, "effect": "fade", "trigger": media, "bookmark": "Third" }]),
    );
    // A copy of the slide has all of it, with one wrapper.
    let (deck, _) = run(deck, json!([{ "op": "duplicate_slide", "slide": 1 }]));
    assert_eq!(animations(&deck), all);
    assert_eq!(slide(&deck, 2)["animations"], all);
    let number = own(&all)["animation"].clone();
    let (deck, _) = run(
        deck,
        json!([
            { "op": "change_animation", "slide": 1, "animation": number, "trigger": "none" },
            { "op": "set_media", "slide": 1, "shape": media, "bookmarks": [] },
            { "op": "delete_shape", "slide": 2, "shape": media },
        ]),
    );
    assert!(own(&animations(&deck)).get("trigger").is_none());
    // Nothing needs the second form any more.
    assert!(!xml(&deck, 1).contains("Fallback") && !xml(&deck, 1).contains("bmk"));
    assert!(!xml(&deck, 2).contains("Fallback") && !xml(&deck, 2).contains("bmk"));
}

#[test]
fn copies_of_shapes_keep_their_bookmarks() {
    let (deck, shape, media) = marked();
    let (deck, _) = run(
        deck,
        json!([{ "op": "add_animation", "slide": 1, "shape": shape, "effect": "fade", "trigger": media, "bookmark": "Second" }]),
    );
    let clip = Clip::shapes(&deck, &deck.slides().unwrap()[0].id, &[shape, media]).unwrap();
    let mut other = build(json!([{ "title": "Other" }]));
    let id = other.slides().unwrap()[0].id.clone();
    let ids = other.paste(&clip, &id).unwrap();
    let all = slide(&other, 1)["animations"].clone();
    let own = all.as_array().unwrap().iter();
    let own = own.filter(|a| a["effect"] == "fade").collect::<Vec<_>>();
    assert_eq!(own.len(), 1);
    assert_eq!(own[0]["bookmark"], "Second");
    assert!(ids.iter().any(|id| own[0]["trigger"] == *id));
}

/// PowerPoint writes the whole timing twice when an effect ends with a bounce.
#[test]
fn timing_that_is_written_twice_is_played_and_changed_once() {
    let (mut deck, shape, _) = marked();
    let add = json!({ "op": "add_animation", "slide": 1, "shape": shape, "effect": "fly" });
    deck.edit(&[add], &Files::new()).unwrap();
    let part = deck.slides().unwrap()[0].part.clone();
    let root = &mut deck.package.edit(&part).unwrap().root;
    let old = root.child("timing").unwrap().clone();
    let mut new = old.clone();
    new.walk_mut(&mut |e| {
        if e.is("anim") {
            e.set("p14:bounceEnd", "40000");
        }
    });
    let mut both = snippet(r#"<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Choice xmlns:p14="http://schemas.microsoft.com/office/powerpoint/2010/main" Requires="p14"/><mc:Fallback/></mc:AlternateContent>"#).unwrap();
    for (holder, timing) in both.elements_mut().zip([new, old]) {
        holder.push(timing);
    }
    root.remove("timing");
    root.push(both);
    assert_eq!(slide(&deck, 1)["animations"][0]["effect"], "fly");

    let (deck, _) = run(
        deck,
        json!([{ "op": "change_animation", "slide": 1, "animation": 1, "delay": 2 }]),
    );
    assert_eq!(slide(&deck, 1)["animations"][0]["delay"], 2.0);
    let written = xml(&deck, 1);
    assert_eq!(written.matches("<p:timing").count(), 2);
    let (new, plain) = written.split_once("<mc:Fallback>").unwrap();
    assert!(new.contains("p14:bounceEnd") && !plain.contains("bounceEnd"));
    assert!(new.contains("delay=\"2000\"") && plain.contains("delay=\"2000\""));
}

#[test]
fn a_file_outside_can_be_cut_too() {
    let deck = build(json!([{ "title": "Plan" }]));
    let (deck, done) = run(
        deck,
        json!([{ "op": "add_media", "slide": 1, "link": "clips/talk.mp4", "trim_start": 2, "fade_out": 1 }]),
    );
    let own = &slide(&deck, 1)["media"][0];
    assert_eq!(own["linked_file"], "clips/talk.mp4");
    assert_eq!(
        (&own["trim_start"], &own["fade_out"]),
        (&json!(2.0), &json!(1.0))
    );

    // An older program only wrote the first of the two forms.
    let mut deck = deck;
    let part = deck.slides().unwrap()[0].part.clone();
    let root = &mut deck.package.edit(&part).unwrap().root;
    root.walk_mut(&mut |e| {
        if e.is("nvPr") {
            e.remove("extLst");
        }
    });
    let shape = &done[0]["shape"];
    let (deck, _) = run(
        deck,
        json!([{ "op": "set_media", "slide": 1, "shape": shape, "trim_end": 3, "bookmarks": [{ "name": "A", "time": 4 }] }]),
    );
    let own = &slide(&deck, 1)["media"][0];
    assert_eq!(own["linked_file"], "clips/talk.mp4");
    assert_eq!(
        (own.get("trim_start"), &own["trim_end"]),
        (None, &json!(3.0))
    );
    assert_eq!(own["bookmarks"][0]["name"], "A");
}

#[test]
fn captions_are_added_by_language_and_stay_through_edits() {
    let (mut deck, _, media) = marked();
    let words = |line: &str| format!("WEBVTT\n\n00:01.000 --> 00:02.000\n{line}\n").into_bytes();
    let files = Files::from([
        ("en.vtt".to_owned(), words("Hello")),
        ("de.vtt".to_owned(), words("Hallo")),
        ("plan.txt".to_owned(), b"These are only words.".to_vec()),
    ]);
    let set = |file: &str, label: &str| json!({ "op": "set_media", "slide": 1, "shape": media, "captions": file, "captions_label": label, "captions_language": "en" });
    assert!(deck.edit(&[set("plan.txt", "A")], &files).is_err());
    deck.edit(
        &[
            set("de.vtt", "English"),
            set("de.vtt", "Deutsch"),
            set("en.vtt", "English"),
        ],
        &files,
    )
    .unwrap();
    let tracks = |deck: &Deck| {
        deck.package
            .part_names()
            .iter()
            .filter(|n| n.ends_with(".vtt"))
            .count()
    };
    assert_eq!(tracks(&deck), 2);
    let (deck, _) = run(
        deck,
        json!([
            { "op": "set_media", "slide": 1, "shape": media, "bookmarks": [], "trim_start": 1 },
            { "op": "duplicate_slide", "slide": 1 },
        ]),
    );
    for slide in deck.slides().unwrap() {
        let own = deck.motion(&slide.part).unwrap().media.remove(0);
        assert!(!own.captions_on_slide && own.bookmarks.is_empty());
        let labels: Vec<&str> = own.captions.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["Deutsch", "English"]);
        let crate::slides::MediaFile::Inside(file) = &own.captions[1].file else {
            panic!("{own:?}")
        };
        let own = captions(&deck.media_bytes(file).unwrap());
        assert_eq!((own.len(), own[0].text.as_str()), (1, "Hello"));
    }
    let gone = |slide: usize| json!({ "op": "set_media", "slide": slide, "shape": media, "captions": "none" });
    let (deck, _) = run(deck, json!([gone(1), gone(2)]));
    assert_eq!(tracks(&deck), 0);
    assert!(slide(&deck, 1)["media"][0].get("captions").is_none());
}
