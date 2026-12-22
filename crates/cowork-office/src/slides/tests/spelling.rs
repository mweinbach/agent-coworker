//! Effects that move words and letters, change their form, lean, or swing around their end.

use super::*;
use crate::render::{Color, Rect};
use crate::slides::motion::{Paint, Part, Playing, Region, Style, Timeline, Tint, Variant};
use crate::slides::stage::{Actor, Layer};
use crate::slides::xml::{XmlDoc, snippet};
use crate::slides::{Piece, Spot, Stage};

const TEXT: &str = "One underlined word\nTwo";

fn blank() -> Deck {
    build(json!([{ "layout": "blank" }]))
}

/// A slide with a text box and one effect on it, whose inside is given.
fn with_effect(node: &str, steps: &str) -> (Deck, String) {
    let (mut deck, answer) = edited(
        blank(),
        json!([
            { "op": "add_text_box", "slide": 1, "x": 100, "y": 100, "width": 400, "text": TEXT, "ref": "words" },
            { "op": "format_text", "slide": 1, "shape": "words", "find": "underlined", "underline": true },
        ]),
    );
    let id = answer[0]["shape"].as_str().unwrap().to_owned();
    let part = deck.slides().unwrap()[0].part.clone();
    let steps = steps.replace(
        "TARGET",
        &format!(r#"<p:tgtEl><p:spTgt spid="{id}"/></p:tgtEl>"#),
    );
    let steps = steps.replace("SHAPE", &id);
    let timing = snippet(&format!(
        r#"<p:timing><p:tnLst><p:par><p:cTn id="1" dur="indefinite" restart="never" nodeType="tmRoot"><p:childTnLst><p:seq concurrent="1" nextAc="seek"><p:cTn id="2" dur="indefinite" nodeType="mainSeq"><p:childTnLst><p:par><p:cTn id="3" fill="hold"><p:stCondLst><p:cond delay="indefinite"/></p:stCondLst><p:childTnLst><p:par><p:cTn id="4" fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst><p:childTnLst><p:par><p:cTn id="5" {node} fill="hold" nodeType="clickEffect"><p:stCondLst><p:cond delay="0"/></p:stCondLst>{steps}</p:cTn></p:par></p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:seq></p:childTnLst></p:cTn></p:par></p:tnLst></p:timing>"#
    ))
    .unwrap();
    let mut doc = XmlDoc::clone(&*deck.package.xml(&part).unwrap());
    doc.root.push(timing);
    deck.package.put_xml(&part, doc);
    (deck, id)
}

fn staged(deck: &Deck) -> Stage {
    let part = deck.slides().unwrap()[0].part.clone();
    deck.stage(&part, 1, false).unwrap()
}

fn actor(stage: &Stage) -> &Actor {
    let mut own = stage.pieces.iter().filter_map(|piece| match piece {
        Piece::Moves(actor) => Some(actor),
        Piece::Still(_) => None,
    });
    own.next().unwrap()
}

fn bits(stage: &Stage) -> Vec<(usize, Spot, &Layer)> {
    let layers = actor(stage).layers.iter();
    layers
        .flat_map(|layer| {
            let Some(Part::Paragraphs(n, _)) = layer.part else {
                assert!(layer.bits.is_empty());
                return Vec::new();
            };
            let own = layer.bits.iter();
            own.map(|(spot, bit)| (n, *spot, bit)).collect()
        })
        .collect()
}

const FADE_IN: &str = r#"<p:childTnLst><p:set><p:cBhvr><p:cTn id="6" dur="1" fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst></p:cTn>TARGET<p:attrNameLst><p:attrName>style.visibility</p:attrName></p:attrNameLst></p:cBhvr><p:to><p:strVal val="visible"/></p:to></p:set><p:animEffect transition="in" filter="fade"><p:cBhvr><p:cTn id="7" dur="500"/>TARGET</p:cBhvr></p:animEffect></p:childTnLst>"#;
const ENTRANCE: &str = r#"presetID="10" presetClass="entr" presetSubtype="0""#;

fn iterate(kind: &str, more: &str) -> String {
    format!(r#"<p:iterate type="{kind}"{more}><p:tmPct val="10000"/></p:iterate>{FADE_IN}"#)
}

/// How much can be seen of each piece at a time.
fn seen(stage: &Stage, at: f64) -> Vec<f32> {
    let mut playing = Playing::default();
    playing.next(&stage.timeline, 0.0);
    let id = &actor(stage).shape.id;
    let own = bits(stage).into_iter().map(|(n, spot, bit)| {
        let pose = playing.pose_text(&stage.timeline, (id, n), &spot, bit.frame, at);
        let is_masked = pose.regions.as_ref().is_some_and(Vec::is_empty);
        if pose.is_visible && !is_masked {
            pose.opacity
        } else {
            0.0
        }
    });
    own.collect()
}

#[test]
fn letters_come_one_after_another() {
    let (deck, _) = with_effect(ENTRANCE, &iterate("lt", ""));
    let stage = staged(&deck);
    let letters = TEXT.chars().filter(|c| !c.is_whitespace()).count();
    let own = bits(&stage);
    assert_eq!(own.len(), letters);
    let numbers: Vec<usize> = own.iter().map(|(_, spot, _)| spot.letter).collect();
    assert_eq!(numbers, (0..letters).collect::<Vec<_>>());
    assert_eq!(own.last().unwrap().1.word, 3);
    // From left to right, each at its own place.
    let first_line = own.iter().filter(|(n, ..)| *n == 0);
    let places: Vec<f32> = first_line.map(|(.., bit)| bit.frame.x).collect();
    assert!(places.windows(2).all(|w| w[0] < w[1]), "{places:?}");
    // Each letter waits a tenth of the half second longer.
    let effect = stage.timeline.effects().next().unwrap();
    assert!((effect.length() - (0.5 + 0.05 * (letters - 1) as f32)).abs() < 1e-4);
    let now = seen(&stage, 0.3);
    assert!(
        (now[0] - 0.6).abs() < 0.01 && (now[2] - 0.4).abs() < 0.01,
        "{now:?}"
    );
    assert_eq!(now[7], 0.0);
    assert!(
        seen(&stage, f64::from(effect.length()))
            .iter()
            .all(|o| *o == 1.0)
    );
    // Before the click there is nothing to see.
    let page = stage.opening(crate::slides::View::Whole).text();
    assert!(!page.contains('O'), "{page}");
}

#[test]
fn words_can_go_backwards_and_keep_their_lines() {
    let (deck, _) = with_effect(ENTRANCE, &iterate("wd", r#" backwards="1""#));
    let stage = staged(&deck);
    let own = bits(&stage);
    assert_eq!(own.len(), 4);
    let now = seen(&stage, 0.12);
    assert!(
        now[3] > now[2] && now[2] > now[1] && now[1] > now[0],
        "{now:?}"
    );
    // The line below a word is cut with it.
    let clips = |layer: &Layer| {
        let mut clips = 0;
        fn visit(ops: &[crate::render::Op], clips: &mut usize) {
            for op in ops {
                if let crate::render::Op::Group { ops, clip, .. } = op {
                    *clips += usize::from(clip.is_some());
                    visit(ops, clips);
                }
            }
        }
        visit(&layer.page.ops, &mut clips);
        clips
    };
    let lines: Vec<usize> = own.iter().map(|(.., bit)| clips(bit)).collect();
    assert_eq!(lines, [0, 1, 0, 0]);
}

#[test]
fn an_effect_can_have_only_some_letters() {
    // "Two" starts after the new line, which counts as one letter.
    let from = TEXT.find("Two").unwrap();
    let target = format!(
        r#"<p:tgtEl><p:spTgt spid="SHAPE"><p:txEl><p:charRg st="{from}" end="{}"/></p:txEl></p:spTgt></p:tgtEl>"#,
        from + 1
    );
    let (deck, _) = with_effect(ENTRANCE, &FADE_IN.replace("TARGET", &target));
    let stage = staged(&deck);
    let own = bits(&stage);
    let texts: Vec<String> = own
        .iter()
        .map(|(.., bit)| bit.page.text().replace(' ', ""))
        .collect();
    assert_eq!(texts, ["Oneunderlinedword", "Tw", "o"]);
    assert_eq!(seen(&stage, 0.0), [1.0, 0.0, 1.0]);
    assert_eq!(seen(&stage, 0.6), [1.0, 1.0, 1.0]);
}

#[test]
fn colors_shift_and_letters_change_their_form() {
    let steps = r##"<p:childTnLst><p:animClr clrSpc="hsl" dir="cw"><p:cBhvr><p:cTn id="6" dur="500" fill="hold"/>TARGET<p:attrNameLst><p:attrName>style.color</p:attrName></p:attrNameLst></p:cBhvr><p:by><p:hsl h="7200000" s="0" l="50000"/></p:by></p:animClr><p:set><p:cBhvr><p:cTn id="7" dur="500" fill="hold"/>TARGET<p:attrNameLst><p:attrName>style.fontWeight</p:attrName></p:attrNameLst></p:cBhvr><p:to><p:strVal val="bold"/></p:to></p:set></p:childTnLst>"##;
    let (deck, _) = with_effect(
        r#"presetID="22" presetClass="emph" presetSubtype="0""#,
        steps,
    );
    let stage = staged(&deck);
    // The letters are apart from the shape, which has no other looks.
    let layers = &actor(&stage).layers;
    assert_eq!(layers.last().unwrap().part, Some(Part::Paragraphs(1, 1)));
    let layer = layers
        .iter()
        .find(|layer| layer.part == Some(Part::Paragraphs(0, 0)))
        .unwrap();
    let looks: Vec<&Variant> = layer.looks.iter().map(|(look, ..)| look).collect();
    let bold = vec![Style::Bold(true)];
    // The new color, bold letters, and both.
    let tint = Tint::By(120.0, 0.0, 0.5);
    let look = |styles: &Vec<Style>, tint: Option<Tint>| Variant {
        styles: styles.clone(),
        color: tint.map(|tint| (Paint::Text, tint)),
    };
    assert_eq!(looks.len(), 3);
    assert_eq!(*looks[0], look(&Vec::new(), Some(tint)));
    assert_eq!(*looks[1], look(&bold, None));
    assert_eq!(*looks[2], look(&bold, Some(tint)));
    let tint = Tint::By(120.0, 0.0, 0.0);
    assert_eq!(tint.of(Color::rgb(255, 0, 0)), Color::rgb(0, 255, 0));
    let mut playing = Playing::default();
    playing.next(&stage.timeline, 0.0);
    let base = Rect::new(0.2, 0.2, 0.2, 0.2);
    let own = playing.pose(
        &stage.timeline,
        (&actor(&stage).shape.id, Part::Whole),
        base,
        1.0,
    );
    assert_eq!(own.dress.styles, bold);
    assert_eq!(own.dress.colors.len(), 1);
}

#[test]
fn a_movement_swings_around_its_end_and_leans() {
    let steps = r##"<p:childTnLst><p:anim calcmode="lin" valueType="num" p14:bounceEnd="40000"><p:cBhvr additive="base"><p:cTn id="6" dur="1000" fill="hold"/>TARGET<p:attrNameLst><p:attrName>ppt_x</p:attrName></p:attrNameLst></p:cBhvr><p:tavLst><p:tav tm="0"><p:val><p:strVal val="0-#ppt_w/2"/></p:val></p:tav><p:tav tm="100000"><p:val><p:strVal val="#ppt_x"/></p:val></p:tav></p:tavLst></p:anim><p:anim from="-1.0" to="0.0" calcmode="lin" valueType="num"><p:cBhvr><p:cTn id="7" dur="1000" fill="hold"/>TARGET<p:attrNameLst><p:attrName>xshear</p:attrName></p:attrNameLst></p:cBhvr></p:anim></p:childTnLst>"##;
    let (deck, id) = with_effect(
        r#"presetID="2" presetClass="entr" presetSubtype="8""#,
        steps,
    );
    let stage = staged(&deck);
    let mut playing = Playing::default();
    playing.next(&stage.timeline, 0.0);
    let base = Rect::new(0.4, 0.4, 0.2, 0.2);
    let at = |now: f64| playing.pose(&stage.timeline, (&id, Part::Whole), base, now);
    assert!((at(0.0).shift.0 + 0.6).abs() < 1e-3);
    assert!((at(0.0).lean.0 + 1.0).abs() < 1e-3);
    // It is there after six tenths, then too far, then back.
    assert!(at(0.6).shift.0.abs() < 1e-3);
    let far = at(0.65).shift.0;
    assert!(far > 0.01 && far < 0.1, "{far}");
    assert!(at(0.8).shift.0 < 0.0);
    assert!(at(1.0).shift.0.abs() < 1e-6 && at(1.0).lean.0.abs() < 1e-6);
}

#[test]
fn shapes_slide_and_stretch_inside_their_place() {
    let steps = r#"<p:childTnLst><p:animEffect transition="in" filter="FILTER"><p:cBhvr><p:cTn id="7" dur="1000"/>TARGET</p:cBhvr></p:animEffect></p:childTnLst>"#;
    let base = Rect::new(0.4, 0.4, 0.2, 0.2);
    let half = |filter: &str| {
        let (deck, id) = with_effect(ENTRANCE, &steps.replace("FILTER", filter));
        let stage = staged(&deck);
        let mut playing = Playing::default();
        playing.next(&stage.timeline, 0.0);
        playing.pose(&stage.timeline, (&id, Part::Whole), base, 0.5)
    };
    let is_near = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() + (a.1 - b.1).abs() < 1e-4;
    // The lower half comes into sight at the top, and only that is drawn.
    let pose = half("slide(fromTop)");
    assert!(is_near(pose.shift, (0.0, -0.1)), "{pose:?}");
    assert!(is_near(pose.scale, (1.0, 1.0)), "{pose:?}");
    assert_eq!(
        pose.regions,
        Some(vec![Region::Rect(Rect::new(0.0, 0.5, 1.0, 0.5))])
    );
    // The left edge stays where it is.
    let pose = half("stretch(fromLeft)");
    assert!(is_near(pose.shift, (-0.05, 0.0)), "{pose:?}");
    assert!(is_near(pose.scale, (0.5, 1.0)), "{pose:?}");
    let pose = half("stretch(across)");
    assert!(is_near(pose.shift, (0.0, 0.0)) && is_near(pose.scale, (0.5, 1.0)));
}

#[test]
fn a_change_by_an_amount_starts_where_the_shape_is() {
    let steps = r#"<p:childTnLst><p:anim by="0.2" calcmode="lin" valueType="num"><p:cBhvr additive="base"><p:cTn id="6" dur="1000" fill="hold"/>TARGET<p:attrNameLst><p:attrName>ppt_x</p:attrName></p:attrNameLst></p:cBhvr></p:anim><p:anim from="10" by="80" calcmode="lin" valueType="num"><p:cBhvr><p:cTn id="7" dur="1000" fill="hold"/>TARGET<p:attrNameLst><p:attrName>r</p:attrName></p:attrNameLst></p:cBhvr></p:anim></p:childTnLst>"#;
    let (deck, id) = with_effect(
        r#"presetID="0" presetClass="emph" presetSubtype="0""#,
        steps,
    );
    let stage = staged(&deck);
    let mut playing = Playing::default();
    playing.next(&stage.timeline, 0.0);
    let base = Rect::new(0.4, 0.4, 0.2, 0.2);
    let at = |now: f64| playing.pose(&stage.timeline, (&id, Part::Whole), base, now);
    assert!(at(0.0).shift.0.abs() < 1e-4 && (at(0.0).turn - 10.0).abs() < 1e-3);
    assert!((at(1.0).shift.0 - 0.2).abs() < 1e-4 && (at(1.0).turn - 90.0).abs() < 1e-3);
}

#[test]
fn letters_and_swings_are_set_by_operations() {
    let (deck, answer) = edited(
        blank(),
        json!([
            { "op": "add_text_box", "slide": 1, "x": 100, "y": 100, "width": 400, "text": TEXT, "ref": "words" },
            { "op": "add_animation", "slide": 1, "shape": "words", "effect": "fly", "duration": 1, "text_by": "letter", "text_delay": 20, "bounce_end": 0.25 },
            { "op": "add_animation", "slide": 1, "shape": "words", "effect": "spin", "start": "after_previous" },
        ]),
    );
    let rows = |deck: &Deck| slide(deck, 1)["animations"].clone();
    let first = &rows(&deck)[0];
    assert_eq!(first["text_by"], "letter");
    assert_eq!(first["text_delay"], 20.0);
    assert_eq!(first["bounce_end"], 0.25);
    let part = deck.slides().unwrap()[0].part.clone();
    let letters = TEXT.chars().filter(|c| !c.is_whitespace()).count();
    let begins = |deck: &Deck| -> Vec<f32> {
        let timeline: Timeline = deck.motion(&part).unwrap().timeline;
        assert!(timeline.effects().all(|e| e.shape == answer[0]["shape"]));
        timeline.effects().map(|e| e.begin).collect()
    };
    // What follows waits for the last letter.
    let length = 1.0 + 0.2 * (letters - 1) as f32;
    assert!((begins(&deck)[1] - length).abs() < 1e-3);
    // Only newer programs know the swing, so the timing is there twice.
    let xml = String::from_utf8(deck.package.bytes(&part).unwrap().to_vec()).unwrap();
    assert!(xml.contains("p14:bounceEnd") && xml.contains("<mc:Fallback>"));

    // Another direction keeps both. Then the text moves as one again.
    let change = |deck: Deck, fields: Value| {
        let mut op = json!({ "op": "change_animation", "slide": 1, "animation": 1 });
        op.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        edited(deck, json!([op])).0
    };
    let deck = change(deck, json!({ "direction": "from_left" }));
    let first = &rows(&deck)[0];
    assert_eq!(
        (&first["text_by"], &first["bounce_end"]),
        (&json!("letter"), &json!(0.25))
    );
    let deck = change(deck, json!({ "text_by": "whole", "bounce_end": 0 }));
    let first = &rows(&deck)[0];
    assert!(first.get("text_by").is_none() && first.get("bounce_end").is_none());
    assert!((begins(&deck)[1] - 1.0).abs() < 1e-3);
    let xml = String::from_utf8(deck.package.bytes(&part).unwrap().to_vec()).unwrap();
    assert!(!xml.contains("AlternateContent"));
    let mut deck = deck;
    let wrong = json!({ "op": "add_animation", "slide": 1, "shape": answer[0]["shape"], "effect": "fade", "bounce_end": 0.1 });
    assert!(deck.edit(&[wrong], &Files::new()).is_err());
}

#[test]
fn odd_texts_are_cut_without_harm() {
    let mut seed = 7u32;
    let mut next = |most: u32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 16) % most
    };
    let letters = [
        "a",
        " ",
        "\t",
        "fi",
        "é",
        "e\u{301}",
        "漢",
        "ש",
        "\u{200d}",
        "👩‍👩‍👧",
        "\n",
        "\u{a0}",
        "-",
    ];
    for kind in ["lt", "wd"] {
        for _ in 0..25 {
            let text: String = (0..next(60)).map(|_| letters[next(13) as usize]).collect();
            let (deck, id) = with_effect(ENTRANCE, &iterate(kind, ""));
            let (deck, _) = edited(
                deck,
                json!([{ "op": "set_text", "slide": 1, "shape": id, "text": format!("x{text}"), "italic": next(2) == 0 }]),
            );
            let stage = staged(&deck);
            let length = stage.timeline.effects().next().unwrap().length();
            assert!(length.is_finite());
            assert!(
                seen(&stage, f64::from(length)).iter().all(|o| *o == 1.0),
                "{text:?}"
            );
        }
    }
}
