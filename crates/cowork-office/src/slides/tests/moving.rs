//! Animations, transitions, and media through the operations.

use super::*;
use crate::slides::motion::{EFFECTS, MediaFile, MediaStart};

/// A slide with a title, three points, and a box.
fn deck() -> (Deck, String) {
    let deck = build(json!([
        { "title": "Plan", "body": ["One", "Two", "Three"] },
        { "title": "Next", "body": ["Four"] },
    ]));
    let (deck, done) = edited(
        deck,
        json!([{ "op": "add_shape", "slide": 1, "x": 100, "y": 100, "width": 60, "height": 40, "fill": "accent1", "text": "Box" }]),
    );
    (deck, done[0]["shape"].as_str().unwrap().to_owned())
}

fn body(deck: &Deck) -> String {
    let slide = slide(deck, 1);
    let shapes = slide["shapes"].as_array().unwrap();
    let own = shapes
        .iter()
        .find(|s| s["text"].as_str().is_some_and(|t| t.starts_with("One")));
    own.unwrap()["id"].as_str().unwrap().to_owned()
}

fn animations(deck: &Deck, position: usize) -> Vec<Value> {
    slide(deck, position)["animations"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn effects(deck: &Deck) -> Vec<String> {
    animations(deck, 1)
        .iter()
        .map(|a| a["effect"].as_str().unwrap().to_owned())
        .collect()
}

fn xml(deck: &Deck, position: usize) -> String {
    let part = deck.slides().unwrap()[position - 1].part.clone();
    deck.package.xml(&part).unwrap().to_xml()
}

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

fn with_media(mut deck: Deck, operations: Value) -> (Deck, Vec<Value>) {
    let mut files = files();
    files.insert("talk.wav".into(), sound());
    files.insert("notes.txt".into(), b"These are only words.".to_vec());
    let done = deck.edit(operations.as_array().unwrap(), &files).unwrap();
    let deck = Deck::open(&deck.save().unwrap()).unwrap();
    assert_sound(&deck);
    (deck, done)
}

#[test]
fn every_effect_can_be_added_and_reads_back() {
    let (deck, shape) = deck();
    for kind in EFFECTS {
        let mut operation = json!({ "op": "add_animation", "slide": 1, "shape": shape, "effect": kind.name, "kind": kind.class.name(), "start": "after_previous", "duration": 1.5, "delay": 0.25 });
        if kind.needs_color {
            operation["color"] = "accent2".into();
        }
        if kind.name == "custom_path" {
            operation["path"] = "M 0 0 L 0.1 0.1".into();
        }
        let (deck, done) = edited(deck.clone(), json!([operation]));
        assert_eq!(done[0]["animation"], 1);
        let own = &animations(&deck, 1)[0];
        assert_eq!(own["effect"], kind.name);
        assert_eq!(own["kind"], kind.class.name());
        assert_eq!(
            (&own["start"], &own["delay"]),
            (&json!("after_previous"), &json!(0.25))
        );
        assert!(
            (own["duration"].as_f64().unwrap() - 1.5).abs() < 0.05
                || ["appear", "transparency"].contains(&kind.name),
            "{own}"
        );
    }
}

#[test]
fn transitions_and_animations_have_sounds() {
    let (deck, shape) = deck();
    let (deck, _) = with_media(
        deck,
        json!([
            { "op": "set_transition", "all": true, "type": "vortex", "sound": "talk.wav", "loop_sound": true },
            { "op": "add_animation", "slide": 1, "shape": shape, "effect": "fade", "sound": "talk.wav" },
            { "op": "add_animation", "slide": 1, "shape": shape, "effect": "spin", "sound": "stop_previous" },
        ]),
    );
    let own = slide(&deck, 1);
    assert_eq!(own["transition"]["sound"], "talk.wav");
    assert_eq!(own["transition"]["loop_sound"], true);
    assert_eq!(own["animations"][0]["sound"], "talk.wav");
    assert_eq!(own["animations"][1]["sound"], "stop_previous");
    // One copy of the file serves every slide.
    let media = |deck: &Deck| {
        let names = deck.package.part_names();
        names.iter().filter(|n| n.ends_with(".wav")).count()
    };
    assert_eq!(media(&deck), 1);
    let part = deck.slides().unwrap()[0].part.clone();
    let motion = deck.motion(&part).unwrap();
    let own = motion.transition.unwrap().sound.unwrap();
    let Some(MediaFile::Inside(file)) = own.media().map(|m| m.file) else {
        panic!("{own:?}")
    };
    assert_eq!(&deck.media_bytes(&file).unwrap()[..], sound());
    // PowerPoint starts the sound by the number of its effect.
    let text = xml(&deck, 1);
    let node = crate::slides::xml::snippet(&text).unwrap();
    let mut found = 0;
    node.walk(&mut |e| {
        let list = e.child("subTnLst").filter(|_| e.is("cTn"));
        if let Some(tn) = list.and_then(|l| l.find("tn")) {
            assert_eq!(tn.attr("val"), e.attr("id"));
            found += 1;
        }
    });
    assert_eq!(found, 2);

    // Other changes leave the sound alone, and a new effect keeps it.
    let (deck, _) = edited(
        deck,
        json!([
            { "op": "set_transition", "slide": 1, "type": "fade", "loop_sound": false },
            { "op": "change_animation", "slide": 1, "animation": 1, "effect": "wipe" },
            { "op": "change_animation", "slide": 1, "animation": 2, "sound": "none" },
        ]),
    );
    let own = slide(&deck, 1);
    assert_eq!(own["transition"]["sound"], "talk.wav");
    assert_eq!(own["transition"].get("loop_sound"), None);
    assert_eq!(own["animations"][0]["sound"], "talk.wav");
    assert_eq!(own["animations"][1].get("sound"), None);

    // A copied slide brings its sounds, and the file goes with the last use.
    let (deck, _) = edited(deck, json!([{ "op": "duplicate_slide", "slide": 1 }]));
    assert_eq!(slide(&deck, 2)["animations"][0]["sound"], "talk.wav");
    let (deck, _) = edited(
        deck,
        json!([
            { "op": "set_transition", "all": true, "sound": "none" },
            { "op": "remove_animation", "all": true },
        ]),
    );
    assert_eq!(media(&deck), 0);
    let mut deck = deck;
    let wrong = json!([{ "op": "set_transition", "slide": 1, "loop_sound": true }]);
    assert!(fails(&mut deck, wrong).contains("needs a sound"));
    let mut files = files();
    files.insert("notes.txt".into(), b"These are only words.".to_vec());
    let wrong = [json!({ "op": "set_transition", "slide": 1, "sound": "notes.txt" })];
    assert!(deck.edit(&wrong, &files).unwrap_err().contains("WAV"));
}

#[test]
fn animations_move_change_and_go() {
    let (deck, shape) = deck();
    let title = slide(&deck, 1)["shapes"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (deck, done) = edited(
        deck,
        json!([
            { "op": "add_animation", "slide": 1, "shape": shape, "effect": "fade" },
            { "op": "add_animation", "slide": 1, "shape": title, "effect": "fly", "direction": "from_left", "start": "with_previous" },
            { "op": "add_animation", "slide": 1, "shape": shape, "effect": "spin", "degrees": 90, "repeat": 3 },
            { "op": "add_animation", "slide": 1, "shape": shape, "effect": "fade", "kind": "exit", "position": 2 },
        ]),
    );
    assert_eq!(done[3]["animation"], 2);
    assert_eq!(effects(&deck), ["fade", "fade", "fly", "spin"]);
    let (deck, done) = edited(
        deck,
        json!([
            { "op": "move_animation", "slide": 1, "animation": 4, "position": 1 },
            { "op": "change_animation", "slide": 1, "animation": 4, "direction": "from_top", "duration": 2 },
            { "op": "change_animation", "slide": 1, "animation": 2, "effect": "wipe", "start": "after_previous" },
        ]),
    );
    assert_eq!(done[0]["animation"], 1);
    assert_eq!(effects(&deck), ["spin", "wipe", "fade", "fly"]);
    let all = animations(&deck, 1);
    assert_eq!(
        (&all[0]["repeat"], &all[0]["duration"]),
        (&json!(3.0), &json!(2.0))
    );
    assert_eq!(
        (&all[1]["start"], &all[1]["kind"]),
        (&json!("after_previous"), &json!("entrance"))
    );
    assert_eq!(
        (&all[3]["direction"], &all[3]["duration"], &all[3]["start"]),
        (&json!("from_top"), &json!(2.0), &json!("with_previous"))
    );

    let (deck, _) = edited(
        deck,
        json!([{ "op": "remove_animation", "slide": 1, "shape": shape }]),
    );
    assert_eq!(effects(&deck), ["fly"]);
    let (deck, _) = edited(
        deck,
        json!([{ "op": "remove_animation", "slide": 1, "animation": 1 }]),
    );
    assert!(!xml(&deck, 1).contains("p:timing"));

    let mut deck = deck;
    assert!(
        fails(
            &mut deck,
            json!([{ "op": "remove_animation", "slide": 1, "animation": 1 }])
        )
        .contains("no animations")
    );
    let wrong = json!([{ "op": "add_animation", "slide": 1, "shape": shape, "effect": "fade", "degrees": 3 }]);
    assert!(fails(&mut deck, wrong).contains("only for the effect spin"));
    let wrong = json!([{ "op": "add_animation", "slide": 1, "shape": shape, "effect": "wipe", "direction": "in" }]);
    assert!(fails(&mut deck, wrong).contains("from_bottom, from_left"));
}

#[test]
fn an_animation_can_wait_for_a_click_on_a_shape_and_stop_doing_so() {
    let (deck, shape) = deck();
    let body = body(&deck);
    let (deck, _) = edited(
        deck,
        json!([
            { "op": "add_animation", "slide": 1, "shape": body, "effect": "fade", "by_paragraph": true },
            { "op": "add_animation", "slide": 1, "shape": shape, "effect": "zoom" },
        ]),
    );
    let (deck, done) = edited(
        deck,
        json!([{ "op": "change_animation", "slide": 1, "animation": 1, "trigger": shape, "duration": 2 }]),
    );
    assert_eq!(done[0]["animation"], 2);
    let all = animations(&deck, 1);
    assert_eq!(
        (&all[0]["effect"], all[0].get("trigger")),
        (&json!("zoom"), None)
    );
    assert_eq!(
        (
            &all[1]["trigger"],
            &all[1]["duration"],
            &all[1]["by_paragraph"]
        ),
        (&json!(shape), &json!(2.0), &json!(true))
    );
    let (deck, _) = edited(
        deck,
        json!([{ "op": "change_animation", "slide": 1, "animation": 2, "trigger": "none" }]),
    );
    assert!(!xml(&deck, 1).contains("interactiveSeq"));
    assert_eq!(effects(&deck), ["zoom", "fade"]);

    // One of them alone starts at once, its paragraphs in turn.
    let part = deck.slides().unwrap()[0].part.clone();
    let timeline = deck.motion(&part).unwrap().timeline.only(2);
    assert!(timeline.starts_itself);
    let begins: Vec<f32> = timeline.effects().map(|e| e.begin).collect();
    assert_eq!(begins, [0.0, 2.0, 4.0]);
    assert!(
        deck.motion(&part)
            .unwrap()
            .timeline
            .only(9)
            .effects()
            .next()
            .is_none()
    );
}

#[test]
fn paragraph_animations_follow_the_text() {
    let (deck, _) = deck();
    let body = body(&deck);
    let (deck, _) = edited(
        deck,
        json!([{ "op": "add_animation", "slide": 1, "shape": body, "effect": "fade", "by_paragraph": true }]),
    );
    let all = animations(&deck, 1);
    assert_eq!((all.len(), &all[0]["by_paragraph"]), (1, &json!(true)));
    let count = |deck: &Deck| xml(deck, 1).matches("presetClass").count();
    assert_eq!(count(&deck), 3);
    let texts =
        |lines: &str| json!([{ "op": "set_text", "slide": 1, "shape": body, "text": lines }]);
    let (more, _) = edited(deck.clone(), texts("One\nTwo\nThree\nFour\nFive"));
    assert_eq!((count(&more), animations(&more, 1).len()), (5, 1));
    let (less, _) = edited(deck.clone(), texts("One"));
    assert_eq!(count(&less), 1);
    let (whole, _) = edited(
        deck,
        json!([{ "op": "change_animation", "slide": 1, "animation": 1, "by_paragraph": false }]),
    );
    assert_eq!(
        (count(&whole), animations(&whole, 1)[0].get("by_paragraph")),
        (1, None)
    );
}

#[test]
fn copies_bring_their_animations() {
    let (deck, shape) = deck();
    let (deck, _) = with_media(
        deck,
        json!([
            { "op": "add_animation", "slide": 1, "shape": shape, "effect": "zoom", "sound": "talk.wav" },
            { "op": "duplicate_shape", "slide": 1, "shape": shape },
            { "op": "duplicate_slide", "slide": 1 },
        ]),
    );
    assert_eq!(effects(&deck), ["zoom", "zoom"]);
    assert_eq!(animations(&deck, 2).len(), 2);
    let clip = Clip::shapes(
        &deck,
        &deck.slides().unwrap()[0].id,
        std::slice::from_ref(&shape),
    )
    .unwrap();
    let mut other = build(json!([{ "title": "Other" }]));
    let slide = other.slides().unwrap()[0].id.clone();
    let ids = other.paste(&clip, &slide).unwrap();
    let all = animations(&other, 1);
    assert_eq!((all.len(), &all[0]["shape"]), (1, &json!(ids[0])));
    // The sound comes along with its file.
    let part = &other.slides().unwrap()[0].part;
    let timeline = other.motion(part).unwrap().timeline;
    let own = timeline.effects().next().unwrap().sound.clone();
    let Some(MediaFile::Inside(file)) = own.and_then(|own| own.media()).map(|m| m.file) else {
        panic!("{timeline:?}")
    };
    assert_eq!(&other.media_bytes(&file).unwrap()[..], sound());
    assert_sound(&other);
}

#[test]
fn only_files_are_asked_for_and_not_the_path_of_an_animation() {
    let operations = json!([
        { "op": "add_animation", "shape": "2", "effect": "custom_path", "path": "M 0 0 L 0.1 0" },
        { "op": "change_animation", "animation": 1, "path": "M 0 0 L 0.2 0", "sound": "bell.wav" },
        { "op": "set_transition", "sound": "stop_previous" },
        { "op": "set_transition", "sound": "none" },
        { "op": "set_transition", "sound": "door.wav" },
        { "op": "add_media", "path": "talk.mp4", "poster": "talk.png" },
        { "op": "add_media", "link": "long.mp4" },
    ]);
    assert_eq!(
        crate::slides::file_paths(&operations),
        ["bell.wav", "door.wav", "talk.mp4", "talk.png"]
    );
}

#[test]
fn sound_is_stored_once_and_plays_as_asked() {
    let (deck, shape) = deck();
    let (deck, done) = with_media(
        deck,
        json!([
            { "op": "add_animation", "slide": 1, "shape": shape, "effect": "fade" },
            { "op": "add_media", "slide": 1, "path": "talk.wav", "start": "automatic", "volume": 40, "loop": true, "trim_start": 1 },
            { "op": "add_media", "slide": 2, "path": "talk.wav", "across_slides": true },
        ]),
    );
    assert_eq!(done[1]["seconds"], 5.0);
    let sounds = deck
        .package
        .part_names()
        .iter()
        .filter(|n| n.ends_with(".wav"))
        .count();
    assert_eq!(sounds, 1);
    let own = &slide(&deck, 1)["media"][0];
    assert_eq!(
        (&own["start"], &own["volume"], &own["loop"]),
        (&json!("automatic"), &json!(40.0), &json!(true))
    );
    assert_eq!(own["trim_start"], 1.0);
    // It starts with the slide, and the box still waits for a click.
    let all = animations(&deck, 1);
    assert_eq!(
        (&all[0]["effect"], &all[0]["duration"]),
        (&json!("play"), &json!(4.0))
    );
    assert_eq!(
        (&all[1]["effect"], &all[1]["start"]),
        (&json!("fade"), &json!("on_click"))
    );
    let first = done[1]["shape"].as_str().unwrap();
    let (deck, _) = with_media(
        deck,
        json!([
            { "op": "set_media", "slide": 1, "shape": first, "start": "on_click", "loop": false, "muted": true, "trim_start": 0 },
            { "op": "duplicate_shape", "slide": 1, "shape": first },
        ]),
    );
    let media = deck.motion(&deck.slides().unwrap()[0].part).unwrap().media;
    assert_eq!(media.len(), 2);
    for own in &media {
        assert!(own.is_muted && !own.loops && own.trim == (0.0, 0.0));
        assert_eq!((own.start, own.volume), (MediaStart::OnClick, 0.4));
    }
    // Nothing of a sound stays when its last picture goes.
    let ids: Vec<&str> = media.iter().map(|m| m.shape.as_str()).collect();
    let (deck, _) = with_media(
        deck,
        json!([{ "op": "delete_shape", "slide": 1, "shapes": ids }, { "op": "delete_slide", "slide": 2 }]),
    );
    assert!(
        !deck
            .package
            .part_names()
            .iter()
            .any(|n| n.ends_with(".wav"))
    );
    assert_eq!(effects(&deck), ["fade"]);
}

#[test]
fn linked_files_stay_outside_and_web_addresses_are_refused() {
    let (deck, _) = deck();
    let (mut deck, _) = with_media(
        deck,
        json!([{ "op": "add_media", "slide": 1, "link": "clips/my talk.mp4", "width": 320 }]),
    );
    assert_eq!(
        slide(&deck, 1)["media"][0]["linked_file"],
        "clips/my%20talk.mp4"
    );
    for link in [
        "https://example.com/a.mp4",
        "/etc/a.mp4",
        "C:/a.mp4",
        "notes.txt",
    ] {
        fails(
            &mut deck,
            json!([{ "op": "add_media", "slide": 1, "link": link }]),
        );
    }
    let mut files = files();
    files.insert("notes.txt".into(), b"These are only words.".to_vec());
    let operation = json!({ "op": "add_media", "slide": 1, "path": "notes.txt" });
    assert!(
        deck.edit(&[operation], &files)
            .unwrap_err()
            .contains("can't play this kind")
    );
}

#[test]
fn transitions_are_set_for_one_slide_or_all() {
    let (deck, _) = deck();
    let (deck, _) = edited(
        deck,
        json!([
            { "op": "set_transition", "all": true, "type": "push", "direction": "from_left", "duration": 1.2 },
            { "op": "set_transition", "slide": 2, "type": "morph", "advance_after_seconds": 5 },
        ]),
    );
    assert_eq!(slide(&deck, 1)["transition"]["direction"], "from_left");
    let second = &slide(&deck, 2)["transition"];
    assert_eq!(
        (&second["type"], &second["advance_after_seconds"]),
        (&json!("morph"), &json!(5.0))
    );
    // Only the time changes, and the kind stays.
    let (deck, _) = edited(
        deck,
        json!([{ "op": "set_transition", "slide": 2, "duration": 3 }]),
    );
    let second = &slide(&deck, 2)["transition"];
    assert_eq!(
        (&second["type"], &second["duration"]),
        (&json!("morph"), &json!(3.0))
    );
    let (deck, _) = edited(
        deck,
        json!([{ "op": "set_transition", "all": true, "type": "none", "advance_by_itself": false }]),
    );
    assert!(!xml(&deck, 1).contains("transition") && !xml(&deck, 2).contains("transition"));
}

/// Moves are only pictures of parts, so together they have to be the whole slide.
#[test]
fn a_stage_put_together_is_the_slide() {
    let (deck, shape) = deck();
    let body = body(&deck);
    let (deck, _) = edited(
        deck,
        json!([
            { "op": "add_animation", "slide": 1, "shape": body, "effect": "fly", "by_paragraph": true },
            { "op": "add_animation", "slide": 1, "shape": shape, "effect": "spin" },
        ]),
    );
    let part = deck.slides().unwrap()[0].part.clone();
    let scale = |page: &crate::render::Page| {
        rasterize(
            page,
            RasterOptions {
                scale: 1.0,
                max_side: 4000,
            },
        )
        .unwrap()
    };
    let whole = scale(&deck.draw(&part, 1, DrawOptions::default()).unwrap().page);
    for is_split in [false, true] {
        let stage = deck.stage(&part, 1, is_split).unwrap();
        assert!(stage.actors().count() >= 2);
        let mut page = crate::render::Page::new(stage.width, stage.height);
        let layers = stage.pieces.iter().flat_map(|piece| match piece {
            Piece::Still(layer) => std::slice::from_ref(layer),
            Piece::Moves(actor) => &actor.layers,
        });
        for layer in layers {
            page.ops.push(crate::render::Op::Group {
                transform: crate::render::Transform::from_translate(layer.rect.x, layer.rect.y),
                clip: None,
                opacity: 1.0,
                ops: layer.page.ops.clone(),
            });
        }
        let again = scale(&page);
        let off = whole
            .rgba
            .iter()
            .zip(&again.rgba)
            .filter(|(a, b)| a.abs_diff(**b) > 2)
            .count();
        assert_eq!(off, 0);
    }
}
