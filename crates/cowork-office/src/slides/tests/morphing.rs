//! What shapes look like on their way from one slide to the next.

use super::*;
use crate::render::{Color, Fill, Op, Page};
use crate::slides::{MorphBy, Passage};

/// Two slides with a box each, made by these fields, and the way of the box.
fn between(old: Value, new: Value, by: MorphBy) -> Vec<Passage> {
    let turn = |slide: usize, own: &Value| {
        let degrees = own.get("rotation").cloned().unwrap_or(json!(0));
        json!({ "op": "set_position", "shape": format!("box{slide}"), "rotation": degrees })
    };
    let turns = [turn(1, &old), turn(2, &new)];
    let shape = |slide: usize, more: Value| {
        let mut op = json!({ "op": "add_shape", "slide": slide, "ref": format!("box{slide}"), "name": "Box", "x": 100, "y": 100, "width": 200, "height": 100 });
        for (name, value) in more.as_object().unwrap() {
            if name != "rotation" {
                op[name] = value.clone();
            }
        }
        op
    };
    let deck = build(json!([{ "layout": "blank" }, { "layout": "blank" }]));
    let (deck, _) = edited(
        deck,
        json!([shape(1, old), shape(2, new), turns[0], turns[1]]),
    );
    let slides = deck.slides().unwrap();
    let stage = |n: usize| deck.stage(&slides[n].part, n + 1, true).unwrap();
    let mut pairs = stage(0).morph(&stage(1), by);
    // The slide numbers are there too.
    pairs.pop().unwrap().passages
}

fn fill_of(page: &Page) -> Option<Color> {
    fn visit(ops: &[Op]) -> Option<Color> {
        ops.iter().find_map(|op| match op {
            Op::Path {
                fill: Some(Fill::Solid(color)),
                ..
            } => Some(*color),
            Op::Group { ops, .. } => visit(ops),
            _ => None,
        })
    }
    visit(&page.ops)
}

#[test]
fn a_shape_is_drawn_again_on_its_way() {
    let old = json!({ "fill": "FF0000", "line": "none", "geometry": "rounded_rectangle" });
    let new = json!({ "fill": "0000FF", "line": "none", "geometry": "rounded_rectangle", "x": 400, "width": 400, "height": 300, "rotation": 90 });
    let passages = between(old.clone(), new, MorphBy::Object);
    let [Passage::Steps { looks, is_clear }] = passages.as_slice() else {
        panic!("{passages:?}");
    };
    assert!(!is_clear && looks.len() > 4);
    // Half way it is purple, and half way in size. The turn is left to the caller.
    let (rect, page) = &looks[looks.len() / 2];
    let color = fill_of(page).unwrap();
    assert!((126..=129).contains(&color.r) && (126..=129).contains(&color.b) && color.g == 0);
    assert!(
        (rect.w - 302.0).abs() < 1.0 && (rect.h - 202.0).abs() < 1.0,
        "{rect:?}"
    );
    assert!((rect.x + rect.w / 2.0).abs() < 0.1 && (rect.y + rect.h / 2.0).abs() < 0.1);

    // A shape that only moves needs one picture.
    let mut moved = old.clone();
    moved["x"] = json!(500);
    let passages = between(old.clone(), moved, MorphBy::Object);
    assert!(matches!(&passages[..], [Passage::Steps { looks, .. }] if looks.len() == 1));

    // Another form can only fade over.
    let star = json!({ "fill": "0000FF", "line": "none", "geometry": "star" });
    let passages = between(old, star, MorphBy::Object);
    let is_fade = |own: &Passage| {
        matches!(
            own,
            Passage::Fades {
                from: Some(_),
                to: Some(_)
            }
        )
    };
    assert!(is_fade(&passages[0]), "{passages:?}");
}

#[test]
fn words_and_letters_find_their_places() {
    let old = json!({ "text": "alpha beta gamma", "fill": "none", "line": "none", "width": 400 });
    let new = json!({ "text": "gamma alpha delta", "fill": "none", "line": "none", "width": 400 });
    let count = |by: MorphBy| {
        let passages = between(old.clone(), new.clone(), by);
        let mut seen = [0; 3];
        for own in &passages {
            match own {
                Passage::Fades {
                    from: Some(a),
                    to: Some(b),
                } => {
                    // It stays as large as it is.
                    assert!((a.0.w - b.0.w).abs() < 0.1, "{a:?} {b:?}");
                    seen[0] += 1;
                }
                Passage::Fades { from: Some(_), .. } => seen[1] += 1,
                Passage::Fades { to: Some(_), .. } => seen[2] += 1,
                other => panic!("{other:?}"),
            }
        }
        seen
    };
    // "beta" leaves and "delta" comes. As a whole, one text leaves for the other.
    assert_eq!(count(MorphBy::Word), [2, 1, 1]);
    assert_eq!(count(MorphBy::Object), [0, 1, 1]);
    let [both, gone, new_ones] = count(MorphBy::Character);
    assert!(both >= 12 && both + gone == 14 && both + new_ones == 15);
}

#[test]
fn shapes_that_have_little_in_common_do_no_harm() {
    let all = [
        json!({ "fill": { "colors": ["FF0000", "00FF00"], "angle": 30 }, "text": "One" }),
        json!({ "fill": "none", "line": "none", "text": "" }),
        json!({ "fill": "00FF00", "shadow": true, "rotation": 270, "text": "One\nTwo" }),
        json!({ "geometry": "line", "width": 0, "height": 0 }),
        json!({ "fill": { "color": "0000FF", "transparency": 50 }, "text": "🙂 é x" }),
    ];
    for old in &all {
        for new in &all {
            for by in [MorphBy::Object, MorphBy::Word, MorphBy::Character] {
                for (rect, page) in between(old.clone(), new.clone(), by)
                    .iter()
                    .flat_map(Passage::looks)
                {
                    assert!(rect.w.is_finite() && rect.h.is_finite());
                    assert!(rasterize(page, RasterOptions::default()).is_ok());
                }
            }
        }
    }
}
