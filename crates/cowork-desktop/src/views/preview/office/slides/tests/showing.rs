//! Presenting as someone does it: with clicks, keys, and time.

use super::*;

const RED: [u8; 3] = [0xE0, 0x30, 0x30];
const WHITE: [u8; 3] = [255; 3];

/// Lets a running show go on for a while, as the frame loop does.
fn wait(rt: &mut Runtime<AppState>, seconds: f64) {
    let mut left = seconds;
    while left > 1e-6 {
        // Longer frames count as a hitch, which the clock leaves out.
        let step = left.min(0.02);
        rt.frame(step);
        rt.update_if(poll);
        left -= step;
    }
    rt.frame(0.0);
}

/// Slides one and two: a red box at the left, and a red box at the right.
fn deck_with(operations: Value) -> Vec<Value> {
    let add = |slide: usize, x: i32| {
        json!({
            "op": "add_shape", "slide": slide, "name": "Box", "x": x, "y": 100, "width": 200,
            "height": 120, "fill": "E03030", "ref": format!("box{slide}")
        })
    };
    let mut all = vec![
        json!({ "op": "add_slide", "layout": "blank" }),
        add(1, 100),
        add(2, 600),
    ];
    all.extend(operations.as_array().unwrap().iter().cloned());
    all
}

fn present(operations: Value) -> Runtime<AppState> {
    let mut rt = open_with(&deck_with(operations));
    click(&mut rt, "slides-present");
    assert!(deck(&rt).is_showing());
    rt.frame(0.016);
    rt
}

fn press_key(rt: &mut Runtime<AppState>, own: Key) {
    key(rt, own, Mods::default());
}

/// Where the animated shape of the current slide is, in points of the slide.
fn shown(rt: &Runtime<AppState>) -> Option<[f32; 4]> {
    let key = rt
        .state
        .preview_ui
        .office
        .as_deref()?
        .deck
        .as_deref()?
        .moving()?;
    let [x, y, w, h] = rt.presented(&key)?.0;
    let [left, top, width, _] = rt.presented("slides-show-page")?.0;
    let zoom = width / deck(rt).now.deck.size().0;
    Some([(x - left) / zoom, (y - top) / zoom, w / zoom, h / zoom])
}

fn is_at(own: Option<[f32; 4]>, x: f32, y: f32) -> bool {
    own.is_some_and(|[left, top, ..]| (left - x).abs() < 1.0 && (top - y).abs() < 1.0)
}

/// The color at a point of the slide.
fn color_at(rt: &mut Runtime<AppState>, x: f32, y: f32) -> [u8; 3] {
    let zoom = deck(rt).show_width / deck(rt).now.deck.size().0;
    let pixels = rt.capture_subtree_pixels("slides-show-page").unwrap();
    let (width, _, rgba) = pixels.to_rgba().unwrap();
    let at = ((y * zoom) as usize * width as usize + (x * zoom) as usize) * 4;
    [rgba[at], rgba[at + 1], rgba[at + 2]]
}

#[test]
fn a_click_brings_a_shape_in_and_back_takes_it_away() {
    let mut rt = present(json!([
        { "op": "add_animation", "slide": 1, "shape": "box1", "effect": "fly", "direction": "from_bottom", "duration": 1 },
    ]));
    assert_eq!(shown(&rt), None);
    rt.pointer_move(550.0, 700.0);
    rt.pointer_down(550.0, 700.0);
    rt.pointer_up(550.0, 700.0);
    rt.frame(0.016);
    assert_eq!(deck(&rt).index(), 0);
    wait(&mut rt, 0.5);
    let [x, y, ..] = shown(&rt).unwrap();
    assert!((x - 100.0).abs() < 1.0 && y > 150.0, "{x} {y}");
    wait(&mut rt, 0.6);
    assert!(is_at(shown(&rt), 100.0, 100.0), "{:?}", shown(&rt));

    press_key(&mut rt, Key::Left);
    assert_eq!(shown(&rt), None);
    press_key(&mut rt, Key::Right);
    press_key(&mut rt, Key::Right);
    assert_eq!(deck(&rt).index(), 1);
    // Going back shows the slide as it was when it was left.
    press_key(&mut rt, Key::Left);
    assert_eq!(deck(&rt).index(), 0);
    assert!(is_at(shown(&rt), 100.0, 100.0));
    press_key(&mut rt, Key::Left);
    assert_eq!(shown(&rt), None);
}

#[test]
fn the_next_click_finishes_an_animation_that_still_runs() {
    let mut rt = present(json!([
        { "op": "add_animation", "slide": 1, "shape": "box1", "effect": "fly", "duration": 5 },
        { "op": "add_animation", "slide": 1, "shape": "box1", "effect": "line", "kind": "path", "direction": "right", "duration": 1 },
    ]));
    press_key(&mut rt, Key::Right);
    wait(&mut rt, 0.3);
    assert!(!is_at(shown(&rt), 100.0, 100.0));
    press_key(&mut rt, Key::Right);
    rt.frame(0.0);
    let [x, y, ..] = shown(&rt).unwrap();
    assert!(
        (y - 100.0).abs() < 1.0 && (99.0..120.0).contains(&x),
        "{x} {y}"
    );
    wait(&mut rt, 1.1);
    let [x, y, ..] = shown(&rt).unwrap();
    assert!((y - 100.0).abs() < 1.0 && x > 150.0, "{x} {y}");
}

#[test]
fn a_slide_can_start_and_go_on_by_itself() {
    let mut rt = present(json!([
        { "op": "add_animation", "slide": 1, "shape": "box1", "effect": "fly", "start": "with_previous", "duration": 1 },
        { "op": "set_transition", "slide": 1, "type": "none", "advance_after_seconds": 2, "advance_on_click": false },
    ]));
    wait(&mut rt, 0.5);
    assert!(shown(&rt).is_some_and(|[_, y, ..]| y > 110.0));
    wait(&mut rt, 0.7);
    assert!(is_at(shown(&rt), 100.0, 100.0));
    // Clicks do nothing on this slide.
    let at = [550.0, 700.0];
    rt.pointer_move(at[0], at[1]);
    rt.pointer_down(at[0], at[1]);
    rt.pointer_up(at[0], at[1]);
    rt.frame(0.016);
    assert_eq!(deck(&rt).index(), 0);
    wait(&mut rt, 1.0);
    assert_eq!(deck(&rt).index(), 1);
}

#[test]
fn a_click_on_a_shape_starts_only_what_belongs_to_it() {
    let mut rt = present(json!([
        { "op": "add_animation", "slide": 1, "shape": "box1", "effect": "line", "kind": "path", "direction": "down", "duration": 1, "trigger": "box1" },
    ]));
    let own = deck(&rt).moving().unwrap();
    click(&mut rt, &own);
    wait(&mut rt, 0.8);
    assert_eq!(deck(&rt).index(), 0);
    assert!(
        shown(&rt).is_some_and(|[_, y, ..]| y > 150.0),
        "{:?}",
        shown(&rt)
    );
    press_key(&mut rt, Key::Right);
    assert_eq!(deck(&rt).index(), 1);
}

#[test]
fn a_push_shows_both_slides_until_it_is_over() {
    let push = json!([{ "op": "set_transition", "slide": 2, "type": "push", "direction": "from_right", "duration": 2 }]);
    let mut rt = present(push.clone());
    assert_eq!(color_at(&mut rt, 200.0, 150.0), RED);
    press_key(&mut rt, Key::Right);
    wait(&mut rt, 0.5);
    // The old slide moves out on the left, and then the new one comes in from the right.
    assert_eq!(color_at(&mut rt, 75.0, 150.0), RED);
    assert_eq!(color_at(&mut rt, 200.0, 150.0), WHITE);
    wait(&mut rt, 1.0);
    assert_eq!(color_at(&mut rt, 850.0, 150.0), RED);
    assert_eq!(color_at(&mut rt, 700.0, 150.0), WHITE);
    wait(&mut rt, 0.6);
    assert_eq!(color_at(&mut rt, 200.0, 150.0), WHITE);
    assert_eq!(color_at(&mut rt, 700.0, 150.0), RED);

    // A click ends a transition. It does not skip the slide.
    let mut rt = present(push);
    press_key(&mut rt, Key::Right);
    wait(&mut rt, 0.3);
    press_key(&mut rt, Key::Right);
    rt.frame(0.0);
    assert_eq!(deck(&rt).index(), 1);
    assert_eq!(color_at(&mut rt, 700.0, 150.0), RED);
}

#[test]
fn a_transition_that_bends_the_picture_ends_on_the_new_slide() {
    for kind in ["vortex", "conveyor", "page_curl", "random"] {
        let mut rt = present(json!([
            { "op": "set_transition", "slide": 2, "type": kind, "duration": 1 },
        ]));
        press_key(&mut rt, Key::Right);
        for _ in 0..4 {
            wait(&mut rt, 0.2);
            color_at(&mut rt, 200.0, 150.0);
        }
        wait(&mut rt, 0.3);
        assert_eq!(color_at(&mut rt, 200.0, 150.0), WHITE, "{kind}");
        assert_eq!(color_at(&mut rt, 700.0, 150.0), RED, "{kind}");
    }
}

#[test]
fn a_morph_moves_the_shape_that_both_slides_have() {
    let mut rt = present(json!([
        { "op": "set_transition", "slide": 2, "type": "morph", "duration": 2 },
    ]));
    press_key(&mut rt, Key::Right);
    wait(&mut rt, 1.0);
    assert_eq!(color_at(&mut rt, 450.0, 150.0), RED);
    assert_eq!(color_at(&mut rt, 200.0, 150.0), WHITE);
    assert_eq!(color_at(&mut rt, 700.0, 150.0), WHITE);
}

#[test]
fn a_morph_changes_colors_and_sizes_on_the_way() {
    let shape = |slide: usize, x: i32, size: i32, fill: &str| json!({ "op": "add_shape", "slide": slide, "name": "Card", "x": x, "y": 300, "width": size, "height": 200, "fill": fill, "line": "none" });
    let mut rt = present(json!([
        shape(1, 100, 100, "FF0000"),
        shape(2, 500, 300, "0000FF"),
        { "op": "set_transition", "slide": 2, "type": "morph", "direction": "by_word", "duration": 2 },
    ]));
    press_key(&mut rt, Key::Right);
    wait(&mut rt, 1.0);
    // Half way it is purple and goes from 300 to 500.
    let own = color_at(&mut rt, 400.0, 400.0);
    assert!(own[0].abs_diff(own[2]) < 24 && own[1] < 8, "{own:?}");
    assert_eq!(color_at(&mut rt, 310.0, 400.0), own);
    assert_eq!(color_at(&mut rt, 290.0, 400.0), WHITE);
    assert_eq!(color_at(&mut rt, 510.0, 400.0), WHITE);
    wait(&mut rt, 1.1);
    assert_eq!(color_at(&mut rt, 510.0, 400.0)[..3], [0, 0, 255]);
}

#[test]
fn nothing_travels_when_motion_is_reduced() {
    let mut rt = open_with(&deck_with(json!([
        { "op": "add_animation", "slide": 1, "shape": "box1", "effect": "fly", "duration": 5 },
        { "op": "set_transition", "slide": 2, "type": "push", "duration": 5 },
    ])));
    rt.state.desktop_settings.reduce_motion = true;
    click(&mut rt, "slides-present");
    rt.frame(0.016);
    assert_eq!(shown(&rt), None);
    press_key(&mut rt, Key::Right);
    assert!(is_at(shown(&rt), 100.0, 100.0));
    press_key(&mut rt, Key::Right);
    wait(&mut rt, 0.1);
    // Both slides stay in place while one fades into the other.
    let own = color_at(&mut rt, 700.0, 150.0);
    assert!(own[0] > 0xE0 && own[1] < 255 && own[1] > 0x30, "{own:?}");
    wait(&mut rt, 0.2);
    assert_eq!(color_at(&mut rt, 700.0, 150.0), RED);
}

#[test]
fn a_show_that_rests_asks_for_no_frames() {
    let mut rt = present(json!([
        { "op": "add_animation", "slide": 1, "shape": "box1", "effect": "fade", "duration": 1 },
    ]));
    let is_changing = |rt: &mut Runtime<AppState>| {
        let mut changed = false;
        rt.frame(0.016);
        rt.update_if(|s, tx| {
            changed = poll(s, tx);
            changed
        });
        changed
    };
    wait(&mut rt, 0.02);
    assert!(!is_changing(&mut rt));
    press_key(&mut rt, Key::Right);
    assert!(is_changing(&mut rt));
    wait(&mut rt, 1.1);
    assert!(!is_changing(&mut rt));
}

#[test]
fn slides_are_drawn_in_the_background() {
    let mut rt = present(json!([]));
    press_key(&mut rt, Key::Escape);
    rt.state.scene_mode = false;
    click(&mut rt, "slides-present");
    let is_drawn = |rt: &mut Runtime<AppState>, x: f32| {
        for _ in 0..500 {
            wait(rt, 0.016);
            if color_at(rt, x, 150.0) == RED {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        false
    };
    assert!(is_drawn(&mut rt, 200.0));
    press_key(&mut rt, Key::Right);
    assert!(is_drawn(&mut rt, 700.0));
    press_key(&mut rt, Key::Right);
    assert!(!deck(&rt).is_showing());
}

/// Which letters of a text can be seen: how much is dark in each fifth of the slide's middle.
fn ink(rt: &mut Runtime<AppState>) -> [usize; 5] {
    let zoom = deck(rt).show_width / deck(rt).now.deck.size().0;
    let pixels = rt.capture_subtree_pixels("slides-show-page").unwrap();
    let (width, _, rgba) = pixels.to_rgba().unwrap();
    let mut out = [0; 5];
    for y in (300.0 * zoom) as usize..(400.0 * zoom) as usize {
        for x in 0..(500.0 * zoom) as usize {
            let at = (y * width as usize + x) * 4;
            if rgba[at] < 100 {
                out[(x as f32 / zoom / 100.0) as usize % 5] += 1;
            }
        }
    }
    out
}

#[test]
fn letters_come_one_by_one_and_become_bold() {
    let mut rt = present(json!([
        { "op": "add_text_box", "slide": 1, "x": 0, "y": 300, "width": 500, "text": "MMMMMMMMMM", "size": 40, "wrap": false, "ref": "words" },
        { "op": "add_animation", "slide": 1, "shape": "words", "effect": "wipe", "direction": "from_top", "duration": 0.2, "text_by": "letter", "text_delay": 100 },
        { "op": "add_animation", "slide": 1, "shape": "words", "effect": "bold_reveal" },
    ]));
    wait(&mut rt, 1.0);
    assert_eq!(ink(&mut rt), [0; 5]);
    press_key(&mut rt, Key::Right);
    wait(&mut rt, 1.0);
    let half = ink(&mut rt);
    assert!(half[0] > 100 && half[1] > 100, "{half:?}");
    assert_eq!(half[3], 0, "{half:?}");
    wait(&mut rt, 1.5);
    let all = ink(&mut rt);
    assert!(all[0] == half[0] && all[2] > 100, "{half:?} {all:?}");
    press_key(&mut rt, Key::Right);
    wait(&mut rt, 1.0);
    let bold = ink(&mut rt);
    assert!(bold[0] as f32 > all[0] as f32 * 1.1, "{all:?} {bold:?}");
}

#[test]
fn a_shape_gets_all_of_its_new_colors() {
    let mut rt = present(json!([
        { "op": "add_shape", "slide": 1, "x": 100, "y": 300, "width": 200, "height": 100, "fill": "CCE0FF", "line": "204080", "text": "MM", "ref": "sign" },
        { "op": "add_animation", "slide": 1, "shape": "sign", "effect": "object_color", "color": "E08030" },
    ]));
    wait(&mut rt, 1.0);
    press_key(&mut rt, Key::Right);
    wait(&mut rt, 2.5);
    // The text and the outline are as orange as the inside.
    for x in 110..290 {
        let own = color_at(&mut rt, x as f32, 350.0);
        let mut both = own.iter().zip([0xE0u8, 0x80, 0x30]);
        assert!(both.all(|(a, b)| a.abs_diff(b) < 3), "{x}: {own:?}");
    }
}
