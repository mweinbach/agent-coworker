//! The panel for animations, transitions, and how video and sound play.

use super::super::media::tests::sound;
use super::super::media::{Place, read, read_sound};
use super::*;
use cowork_office::render::{RasterOptions, rasterize};
use cowork_office::slides::{Class, DrawOptions, MediaFile, Sound, Start, Timeline, Unit};

/// Slide 2 with its panel open and its second shape chosen.
fn open_panel() -> Runtime<AppState> {
    let mut rt = open_deck();
    click(&mut rt, "slides-thumb-1");
    let body = middle_of(&rt, 1);
    press(&mut rt, body, body);
    click(&mut rt, "slides-motion-toggle");
    assert_eq!(deck(&rt).selected.len(), 1);
    rt
}

fn timeline(rt: &Runtime<AppState>) -> Timeline {
    let e = deck(rt);
    e.now.deck.motion(e.part().unwrap()).unwrap().timeline
}

/// The effects of the open slide by name, in their order.
fn effects(rt: &Runtime<AppState>) -> Vec<&'static str> {
    let timeline = timeline(rt);
    let rows = timeline.rows();
    rows.iter().map(|row| row.kind().unwrap().0.name).collect()
}

fn choose(rt: &mut Runtime<AppState>, control: &str, choice: &str) {
    show(rt, control);
    click(rt, control);
    let choice = format!("slides-motion-{choice}");
    rt.update(|_, tx| tx.scroll_into_view(choice.clone()));
    rt.frame(1.0);
    click(rt, &choice);
}

/// Scrolls the panel to a control.
fn show(rt: &mut Runtime<AppState>, control: &str) {
    rt.update(|_, tx| tx.scroll_into_view_in("slides-motion-body", control));
    rt.frame(1.0);
}

fn add(rt: &mut Runtime<AppState>, kind: &str, effect: &str) {
    show(rt, "slides-motion-Add");
    click(rt, "slides-motion-Add");
    click(rt, &format!("slides-motion-kind-{kind}"));
    let choice = format!("slides-motion-add-{effect}");
    rt.update(|_, tx| tx.scroll_into_view(choice.clone()));
    rt.frame(1.0);
    click(rt, &choice);
}

fn type_number(rt: &mut Runtime<AppState>, field: &str, number: &str) {
    let field = format!("slides-motion-number-{field}");
    show(rt, &field);
    click(rt, &field);
    key(rt, Key::Command('a'), command());
    key(rt, Key::Backspace, Mods::default());
    type_text(rt, number);
    key(rt, Key::Enter, Mods::default());
}

fn undo(rt: &mut Runtime<AppState>) {
    rt.update(|s, _| {
        with(s, |e| e.step(true));
    });
    rt.frame(0.016);
}

fn wait(rt: &mut Runtime<AppState>, seconds: f64) {
    for _ in 0..(seconds / 0.02) as usize {
        rt.frame(0.02);
        rt.update_if(poll);
    }
}

#[test]
fn an_animation_is_added_changed_moved_and_removed() {
    let mut rt = open_panel();
    let before = saved_text(&mut rt);
    add(&mut rt, "entrance", "fly");
    add(&mut rt, "exit", "fade");
    assert_eq!(effects(&rt), ["fly", "fade"]);
    assert_eq!(timeline(&rt).rows()[1].first().class, Class::Exit);
    // The new one is chosen, so its settings are shown.
    assert_eq!(deck(&rt).picked_animation(), Some(2));
    assert!(rt.presented("slides-animation-2-settings").is_some());

    click(&mut rt, "slides-animation-1");
    choose(&mut rt, "slides-motion-Direction", "choose-From left");
    choose(&mut rt, "slides-motion-Start", "choose-After previous");
    choose(&mut rt, "slides-motion-Repeat", "choose-3 times");
    type_number(&mut rt, "Duration", "1.5");
    type_number(&mut rt, "Delay", "0.25");
    let own = timeline(&rt);
    let rows = own.rows();
    assert_eq!(rows[0].kind().unwrap().1, "from_left");
    let first = rows[0].first();
    assert_eq!(first.start, Start::After);
    assert_eq!(
        (first.pace.duration, first.delay, first.pace.repeat),
        (1.5, 0.25, 3.0)
    );
    // Typing in the panel leaves the chosen shape alone.
    assert_eq!(deck(&rt).selected.len(), 1);

    show(&mut rt, "slides-motion-By paragraph");
    click(&mut rt, "slides-motion-By paragraph");
    assert!(timeline(&rt).rows()[0].is_by_paragraph());
    assert_eq!(timeline(&rt).rows()[0].effects.len(), 2);
    show(&mut rt, "slides-motion-Move later");
    click(&mut rt, "slides-motion-Move later");
    assert_eq!(effects(&rt), ["fade", "fly"]);
    assert_eq!(deck(&rt).picked_animation(), Some(2));
    show(&mut rt, "slides-motion-remove");
    click(&mut rt, "slides-motion-remove");
    assert_eq!(effects(&rt), ["fade"]);

    // Every change was one step: two added, five settings, paragraphs, order, and removal.
    for _ in 0..10 {
        assert!(deck(&rt).is_dirty());
        undo(&mut rt);
    }
    assert!(!deck(&rt).is_dirty());
    assert_eq!(saved_text(&mut rt), before);
}

#[test]
fn an_animation_can_start_with_a_click_on_another_shape() {
    let mut rt = open_panel();
    add(&mut rt, "emphasis", "fill_color");
    let title = deck(&rt).shapes()[0].id.clone();
    choose(&mut rt, "slides-motion-Start", &format!("click-{title}"));
    assert_eq!(timeline(&rt).triggers[0].cause.shape, title);
    assert_eq!(deck(&rt).picked_animation(), Some(1));
    // The color comes from the same swatches as fills.
    let before = deck(&rt).effect_color().unwrap();
    rt.update(|s, _| {
        with(s, |e| e.change_effect_color("#7030A0"));
    });
    assert_ne!(deck(&rt).effect_color().unwrap(), before);
    choose(&mut rt, "slides-motion-Start", "choose-With previous");
    let own = timeline(&rt);
    assert!(own.triggers.is_empty() && own.starts_itself);
}

#[test]
fn a_text_comes_by_letter_and_swings_at_its_end() {
    let mut rt = open_panel();
    let before = saved_text(&mut rt);
    add(&mut rt, "entrance", "fly");
    choose(&mut rt, "slides-motion-Text", "choose-By letter");
    let spread = |rt: &Runtime<AppState>| timeline(rt).rows()[0].spread();
    assert_eq!(spread(&rt).unwrap().unit, Unit::Letter);
    type_number(&mut rt, "TextDelay", "30");
    assert!((spread(&rt).unwrap().gap - 0.15).abs() < 1e-4);
    type_number(&mut rt, "Bounce", "0.25");
    assert_eq!(timeline(&rt).rows()[0].first().bounce, 0.5);
    // It stays when another setting changes.
    choose(&mut rt, "slides-motion-Direction", "choose-From left");
    assert_eq!(spread(&rt).unwrap().unit, Unit::Letter);
    assert_eq!(timeline(&rt).rows()[0].first().bounce, 0.5);
    choose(&mut rt, "slides-motion-Text", "choose-All at once");
    assert_eq!(spread(&rt), None);
    for _ in 0..6 {
        undo(&mut rt);
    }
    assert!(!deck(&rt).is_dirty());
    assert_eq!(saved_text(&mut rt), before);
}

#[test]
fn a_transition_is_set_for_one_slide_or_for_all() {
    let mut rt = open_panel();
    choose(&mut rt, "slides-motion-Transition", "choose-Push");
    choose(
        &mut rt,
        "slides-motion-TransitionDirection",
        "choose-From top",
    );
    type_number(&mut rt, "Transition", "2");
    type_number(&mut rt, "Advance", "5");
    let of = |rt: &Runtime<AppState>, slide: usize| {
        let e = deck(rt);
        let part = &e.now.slides[slide].part;
        e.now.deck.motion(part).unwrap().transition
    };
    let own = of(&rt, 1).unwrap();
    assert_eq!(
        (own.name.as_str(), own.direction),
        ("push", Some("from_top"))
    );
    assert_eq!(
        (own.duration, own.after, own.on_click),
        (2.0, Some(5.0), true)
    );
    assert!(of(&rt, 0).is_none());
    show(&mut rt, "slides-motion-all");
    click(&mut rt, "slides-motion-all");
    assert_eq!(of(&rt, 0), Some(own.clone()));
    assert_eq!(of(&rt, 2), Some(own.clone()));
    undo(&mut rt);
    assert!(of(&rt, 0).is_none());
    // An empty field means that the slide never goes on by itself.
    type_number(&mut rt, "Advance", "");
    assert_eq!(of(&rt, 1).unwrap().after, None);
}

#[test]
fn every_transition_can_be_chosen() {
    let mut rt = open_panel();
    for own in cowork_office::slides::transitions() {
        choose(
            &mut rt,
            "slides-motion-Transition",
            &format!("choose-{}", own.label),
        );
        let e = deck(&rt);
        let now = e.now.deck.motion(e.part().unwrap()).unwrap().transition;
        let now = now.map_or("none".to_owned(), |now| now.name);
        assert_eq!(now, own.name);
        let shown = rt.presented("slides-motion-TransitionDirection").is_some();
        assert_eq!(shown, own.directions.len() > 1, "{}", own.name);
    }
}

#[test]
fn the_slide_plays_in_the_editor_and_returns_to_what_it_was() {
    let mut rt = open_panel();
    add(&mut rt, "entrance", "fly");
    // A new effect shows what it does.
    let is_on = |rt: &Runtime<AppState>| rt.presented("slides-rehearsal").is_some();
    wait(&mut rt, 0.2);
    assert!(is_on(&rt));
    wait(&mut rt, 1.6);
    assert!(deck(&rt).rehearsal.is_none() && !is_on(&rt));

    choose(&mut rt, "slides-motion-Transition", "choose-Fade");
    wait(&mut rt, 3.0);
    assert!(deck(&rt).rehearsal.is_none());
    click(&mut rt, "slides-motion-play");
    wait(&mut rt, 0.1);
    assert!(is_on(&rt));
    // A click on the slide ends it, and moves nothing.
    let at = middle_of(&rt, 1);
    press(&mut rt, at, at);
    assert!(!is_on(&rt));
    click(&mut rt, "slides-motion-play");
    wait(&mut rt, 0.1);
    assert!(deck(&rt).rehearsal.is_some());
    undo(&mut rt);
    assert!(deck(&rt).rehearsal.is_none());
}

#[test]
fn the_panel_goes_below_the_slide_where_there_is_no_room_beside_it() {
    let mut rt = open_panel();
    let place = |rt: &Runtime<AppState>| {
        let slide = rt.presented("slides-body").unwrap().0;
        let panel = rt.presented("slides-motion").unwrap().0;
        (slide, panel)
    };
    let (slide, panel) = place(&rt);
    assert!(panel[0] >= slide[0] + slide[2] && panel[1] == slide[1]);
    rt.set_viewport((620., 800.), 1.);
    rt.frame(0.016);
    rt.frame(0.016);
    let (slide, panel) = place(&rt);
    assert!(panel[1] >= slide[1] + slide[3] && panel[0] == slide[0]);
    assert!(slide[3] > 200. && panel[1] + panel[3] <= 800.);
    key(&mut rt, Key::Escape, Mods::default());
}

#[test]
fn a_sound_is_added_and_its_settings_change() {
    let mut rt = open_panel();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("bell.wav");
    std::fs::write(&path, sound(2.0)).unwrap();
    let place = Place::new(
        folder.path().to_str().unwrap(),
        folder.path().join("deck/Plan.pptx").to_str().unwrap(),
    );
    let added = read(&path, &place, 1 << 20);
    rt.update(|s, _| {
        with(s, |e| e.place_media(&path, added));
    });
    rt.frame(0.016);
    let own = |rt: &Runtime<AppState>| deck(rt).motion.as_ref().unwrap().motion.media[0].clone();
    assert!(matches!(own(&rt).file, MediaFile::Inside(_)));
    assert_eq!(deck(&rt).selected, [own(&rt).shape]);
    choose(&mut rt, "slides-motion-MediaStart", "choose-With the slide");
    show(&mut rt, "slides-motion-Loop until stopped");
    click(&mut rt, "slides-motion-Loop until stopped");
    type_number(&mut rt, "TrimStart", "0.5");
    let now = own(&rt);
    assert!(now.loops);
    assert_eq!(now.start.name(), "automatic");
    assert_eq!(now.trim, (0.5, 0.0));
    // Nothing would be left of it.
    type_number(&mut rt, "TrimEnd", "9");
    assert!(deck(&rt).error.is_some());
    assert_eq!(own(&rt).trim, (0.5, 0.0));
    for _ in 0..4 {
        undo(&mut rt);
    }
    assert!(!deck(&rt).is_dirty());

    // Without room for it, a file in the workspace is linked. Its folder has to exist.
    let message = read(&path, &place, 100).err().unwrap();
    assert!(message.contains("too large"), "{message}");
    std::fs::create_dir(folder.path().join("deck")).unwrap();
    let added = read(&path, &place, 100);
    rt.update(|s, _| {
        with(s, |e| e.place_media(&path, added));
    });
    assert_eq!(own(&rt).file, MediaFile::Linked("../bell.wav".into()));
    rt.frame(0.016);
    type_number(&mut rt, "TrimStart", "0.25");
    assert_eq!(own(&rt).trim, (0.25, 0.0));
    std::fs::write(&path, "just words").unwrap();
    assert!(read(&path, &place, 1 << 20).is_err());
}

#[test]
fn a_moment_of_a_video_becomes_its_picture() {
    let mut deck_with = Deck::open(&sample()).unwrap();
    let files = Files::from([("talk.mp4".to_owned(), b"\0\0\0\x18ftypmp42".to_vec())]);
    let op = json!({ "op": "add_media", "slide": 1, "path": "talk.mp4", "x": 300, "y": 100, "width": 320, "height": 180 });
    deck_with.edit(&[op], &files).unwrap();
    let mut rt = open(&deck_with.save().unwrap());
    let own = deck(&rt).motion.as_ref().unwrap().motion.media[0].clone();
    assert!(own.is_video);
    // The color in the middle of the video.
    let color_of = |rt: &Runtime<AppState>| {
        let e = deck(rt);
        let page = e
            .now
            .deck
            .draw(e.part().unwrap(), 1, DrawOptions::default());
        let page = rasterize(&page.unwrap().page, RasterOptions::default()).unwrap();
        let scale = page.width as f32 / e.now.deck.size().0;
        let at = |points: f32| (points * scale) as usize;
        let at = (at(190.0) * page.width as usize + at(460.0)) * 4;
        [page.rgba[at], page.rgba[at + 1], page.rgba[at + 2]]
    };
    let give = |rt: &mut Runtime<AppState>, picture: Option<Vec<u8>>| {
        let op = json!({ "op": "set_media", "slide": 1, "shape": own.shape });
        rt.update(|s, _| {
            with(s, |e| e.place_cover(op, picture));
        });
        rt.frame(0.016);
    };
    give(&mut rt, None);
    assert!(deck(&rt).error.is_some());
    assert!(!deck(&rt).is_dirty());
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("red.png");
    rune::render::write_png(&path, 32, 18, &[200, 0, 0, 255].repeat(32 * 18)).unwrap();
    let png = std::fs::read(path).unwrap();
    let is_red = |rt: &Runtime<AppState>| {
        let [r, g, b] = color_of(rt);
        r > 150 && g < 60 && b < 60
    };
    assert!(!is_red(&rt));
    give(&mut rt, Some(png));
    assert!(is_red(&rt), "{:?}", color_of(&rt));
    undo(&mut rt);
    assert!(!is_red(&rt));
}

#[test]
fn sounds_are_chosen_looped_spread_and_removed_in_the_panel() {
    let mut rt = open_panel();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("bell.wav");
    std::fs::write(&path, sound(0.5)).unwrap();
    let words = folder.path().join("words.wav");
    std::fs::write(&words, "These are only words.").unwrap();
    // The file dialog itself belongs to the system.
    let give = |rt: &mut Runtime<AppState>, path: &std::path::Path, op: Value| {
        let bytes = read_sound(path, 1 << 20);
        rt.update(|s, _| {
            with(s, |e| e.place_sound(path, op, bytes));
        });
        rt.frame(0.016);
    };
    let transition = |rt: &Runtime<AppState>, slide: usize| {
        let e = deck(rt);
        let part = &e.now.slides[slide].part;
        e.now.deck.motion(part).unwrap().transition
    };
    let name = |sound: Option<Sound>| match sound {
        Some(Sound::Play { name, loops, .. }) => (name, loops),
        other => panic!("{other:?}"),
    };
    let here = deck(&rt).slide.clone();
    let op = json!({ "op": "set_transition", "slides": [here] });
    give(&mut rt, &words, op.clone());
    assert!(deck(&rt).error.as_ref().unwrap().contains("WAV"));
    assert!(transition(&rt, 1).is_none());

    give(&mut rt, &path, op);
    // It plays at once.
    assert!(deck(&rt).rehearsal.is_some());
    wait(&mut rt, 2.0);
    assert!(deck(&rt).rehearsal.is_none());
    let own = transition(&rt, 1).unwrap().sound;
    assert_eq!(name(own), ("bell.wav".into(), false));
    let check = "slides-motion-Loop until the next sound";
    show(&mut rt, check);
    click(&mut rt, check);
    show(&mut rt, "slides-motion-all");
    click(&mut rt, "slides-motion-all");
    for slide in 0..deck(&rt).count() {
        let own = transition(&rt, slide).unwrap().sound;
        assert_eq!(name(own), ("bell.wav".into(), true), "{slide}");
    }
    let control = "slides-motion-sound-Transition";
    choose(&mut rt, control, "choose-Stop the previous sound");
    assert_eq!(transition(&rt, 1).unwrap().sound, Some(Sound::Stop));
    choose(&mut rt, control, "choose-No sound");
    assert!(transition(&rt, 1).is_none_or(|own| own.sound.is_none()));
    undo(&mut rt);
    assert_eq!(transition(&rt, 1).unwrap().sound, Some(Sound::Stop));

    // An animation has its own.
    add(&mut rt, "entrance", "fade");
    let here = deck(&rt).slide.clone();
    let op = json!({ "op": "change_animation", "slide": here, "animation": 1 });
    give(&mut rt, &path, op);
    let sound_of = |rt: &Runtime<AppState>| timeline(rt).effects().next().unwrap().sound.clone();
    assert_eq!(name(sound_of(&rt)), ("bell.wav".into(), false));
    choose(&mut rt, "slides-motion-sound-Animation", "choose-No sound");
    assert_eq!(sound_of(&rt), None);
}
