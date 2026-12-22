use super::presets::{EffectKind, Wish};
use super::write::{Entry, entries, new_effect, put_entries, sequence, stretch};
use super::*;
use crate::render::Rect;
use crate::slides::theme::{Scheme, Theme};
use crate::slides::xml::{Element, snippet};

const BASE: Rect = Rect {
    x: 0.4,
    y: 0.4,
    w: 0.2,
    h: 0.2,
};
const WHOLE: (&str, Part) = ("4", Part::Whole);

fn slide(more: &str) -> Element {
    snippet(&format!(
        r#"<p:sld><p:cSld><p:spTree><p:sp><p:nvSpPr><p:cNvPr id="4" name="Box"/></p:nvSpPr><p:spPr/><p:txBody><a:p><a:r><a:t>One</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld><p:clrMapOvr/>{more}</p:sld>"#
    ))
    .unwrap()
}

fn read(slide: &Element) -> Timeline {
    let scheme = Scheme::new(std::sync::Arc::new(Theme::default()), None);
    Timeline::read(slide, &scheme)
}

fn wish(name: &str, class: Option<Class>) -> Wish {
    let kind = EffectKind::find(name, class).unwrap();
    Wish {
        kind,
        class: class.unwrap_or(kind.class),
        direction: kind.directions[0].0,
        seconds: kind.duration,
        color: kind
            .needs_color
            .then(|| snippet(r#"<a:srgbClr val="FF0000"/>"#).unwrap()),
        amount: None,
        path: (kind.name == "custom_path").then(|| "M 0 0 L 0.1 0.2 E".to_owned()),
    }
}

fn entry(wish: &Wish, start: Start, delay: f32, part: Part) -> Entry {
    Entry {
        start,
        delay,
        length: wish.seconds,
        node: new_effect(wish, "4", part, Some(0)).unwrap(),
    }
}

fn with(entries: Vec<Entry>) -> Element {
    let mut slide = slide("");
    put_entries(&mut slide, None, entries).unwrap();
    slide
}

fn at(timeline: &Timeline, playing: &Playing, now: f64) -> Pose {
    playing.pose(timeline, WHOLE, BASE, now)
}

#[test]
fn each_effect_reads_back_as_itself_and_ends_where_it_should() {
    for kind in EFFECTS {
        let classes = [Some(kind.class), kind.leaves.then_some(Class::Exit)];
        for class in classes.into_iter().flatten() {
            for (direction, _) in kind.directions {
                let mut wish = wish(kind.name, Some(class));
                wish.direction = direction;
                let timeline = read(&with(vec![entry(&wish, Start::Click, 0.0, Part::Whole)]));
                let what = format!("{} {class:?} {direction}", kind.name);
                let effect = timeline.effects().next().expect(&what);
                assert_eq!(EffectKind::of(effect), Some((*kind, *direction)), "{what}");
                assert_eq!(effect.class, class, "{what}");
                assert!(
                    (effect.pace.length() - kind.duration).abs() < 0.03,
                    "{what}: {effect:?}"
                );

                let before = at(&timeline, &Playing::default(), 0.0);
                assert_eq!(before.is_visible, class != Class::Entrance, "{what}");
                let mut playing = Playing::default();
                playing.next(&timeline, 10.0).unwrap();
                let end = at(&timeline, &playing, 10.0 + f64::from(kind.duration) + 0.1);
                assert_eq!(end.is_visible, class != Class::Exit, "{what}");
                if class == Class::Entrance {
                    let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
                    assert!(
                        near(end.shift.0, 0.0) && near(end.shift.1, 0.0),
                        "{what}: {end:?}"
                    );
                    assert!(
                        near(end.scale.0, 1.0) && near(end.scale.1, 1.0),
                        "{what}: {end:?}"
                    );
                    assert!(
                        near(end.turn, 0.0) && near(end.opacity, 1.0),
                        "{what}: {end:?}"
                    );
                    assert_eq!(end.regions, None, "{what}");
                }
                // On the way something is different from both ends.
                let jumps = ["underline", "bold_reveal"].contains(&kind.name);
                if kind.duration > 0.01 && !jumps {
                    let part = if kind.name == "bold_flash" { 0.55 } else { 0.4 };
                    let middle = at(&timeline, &playing, 10.0 + f64::from(kind.duration) * part);
                    assert!(middle != end || class == Class::Exit, "{what}: {middle:?}");
                    assert_ne!(middle, before, "{what}");
                }
            }
        }
    }
}

#[test]
fn flying_in_starts_outside_the_slide() {
    let mut fly = wish("fly", None);
    fly.direction = "from_left";
    let timeline = read(&with(vec![entry(&fly, Start::Click, 0.0, Part::Whole)]));
    let mut playing = Playing::default();
    playing.next(&timeline, 0.0);
    let start = at(&timeline, &playing, 0.0);
    // The middle of the shape is half its width left of the edge.
    assert!((start.shift.0 - -0.6).abs() < 1e-4, "{start:?}");
    let half = at(&timeline, &playing, 0.25);
    assert!((half.shift.0 - -0.3).abs() < 1e-4, "{half:?}");
}

#[test]
fn effects_wait_for_each_other() {
    let (fade, spin) = (wish("fade", None), wish("spin", None));
    let list = vec![
        entry(&fade, Start::Click, 0.0, Part::Whole),
        entry(&spin, Start::With, 0.25, Part::Whole),
        entry(&fade, Start::After, 1.0, Part::Whole),
        entry(&fade, Start::Click, 0.0, Part::Whole),
    ];
    let slide = with(list);
    let timeline = read(&slide);
    let begins: Vec<Vec<f32>> = timeline
        .steps
        .iter()
        .map(|s| s.effects.iter().map(|e| e.begin).collect())
        .collect();
    assert_eq!(begins, [vec![0.0, 0.25, 3.25], vec![0.0]]);
    assert!(!timeline.starts_itself);

    // Taking it apart and putting it back changes nothing.
    let effects: Vec<&Effect> = timeline.steps.iter().flat_map(|s| &s.effects).collect();
    let flat = entries(sequence(&slide, None).unwrap(), &effects).unwrap();
    let mut again = slide.clone();
    put_entries(&mut again, None, flat).unwrap();
    assert_eq!(again.to_xml(), slide.to_xml());

    let mut ids = Vec::new();
    slide.walk(&mut |e| {
        if e.is("cTn") {
            ids.push(e.attr("id").unwrap().parse::<usize>().unwrap());
        }
    });
    assert_eq!(ids, (1..=ids.len()).collect::<Vec<_>>());
}

#[test]
fn a_first_effect_that_follows_starts_with_the_slide() {
    let slide = with(vec![entry(
        &wish("fade", None),
        Start::After,
        0.0,
        Part::Whole,
    )]);
    assert!(read(&slide).starts_itself);
    let begin = slide
        .find("cTn")
        .unwrap()
        .path(&["childTnLst", "seq", "cTn"])
        .unwrap();
    let xml = slide.to_xml();
    assert!(
        xml.contains(&format!(
            r#"<p:cond evt="onBegin" delay="0"><p:tn val="{}"/>"#,
            begin.attr("id").unwrap()
        )),
        "{xml}"
    );
    // Back does not undo what the slide did by itself.
    let timeline = read(&slide);
    let mut playing = Playing::default();
    playing.next(&timeline, 0.0);
    assert!(!playing.back(&timeline));
}

#[test]
fn a_click_hurries_and_back_undoes() {
    let fly = wish("fly", None);
    let spin = wish("spin", None);
    let list = vec![
        entry(&fly, Start::Click, 0.0, Part::Whole),
        entry(&spin, Start::Click, 0.0, Part::Whole),
    ];
    let timeline = read(&with(list));
    let mut playing = Playing::default();
    playing.next(&timeline, 0.0);
    assert!(playing.ends(&timeline) > 0.1);
    playing.next(&timeline, 0.1);
    let pose = at(&timeline, &playing, 0.1);
    assert!(pose.shift.0.abs() + pose.shift.1.abs() < 1e-4);
    assert!(playing.next(&timeline, 0.2).is_none());
    assert!((at(&timeline, &playing, 1.1).turn - 180.0).abs() < 0.5);
    assert!(playing.back(&timeline));
    assert_eq!(at(&timeline, &playing, 1.1).turn, 0.0);
    assert!(playing.back(&timeline));
    assert!(!at(&timeline, &playing, 1.1).is_visible);
    assert!(!playing.back(&timeline));
    // Reduced motion jumps to the end.
    let mut still = Playing::default();
    still.is_still = true;
    still.next(&timeline, 5.0);
    assert!(!still.is_moving(&timeline, 5.0));
    assert!(at(&timeline, &still, 5.0).shift.1.abs() < 1e-4);
}

#[test]
fn paragraphs_come_one_by_one() {
    let fade = wish("fade", None);
    let list = vec![
        entry(&fade, Start::Click, 0.0, Part::Body),
        entry(&fade, Start::With, 0.0, Part::Paragraphs(0, 0)),
        entry(&fade, Start::Click, 0.0, Part::Paragraphs(1, 1)),
    ];
    let slide = with(list);
    let timeline = read(&slide);
    assert_eq!(timeline.rows().len(), 1);
    assert!(
        slide
            .to_xml()
            .contains(r#"<p:bldP spid="4" grpId="0" build="p" animBg="1"/>"#)
    );
    let mut playing = Playing::default();
    playing.next(&timeline, 0.0);
    let seen = |playing: &Playing, n| {
        playing
            .pose(&timeline, ("4", Part::Paragraphs(n, n)), BASE, 2.0)
            .is_visible
    };
    assert!(seen(&playing, 0) && !seen(&playing, 1) && seen(&playing, 2));
}

#[test]
fn rewinding_and_endless_effects() {
    let spin = wish("spin", None);
    let mut own = entry(&spin, Start::Click, 0.0, Part::Whole);
    own.node.child_mut("cTn").unwrap().set("fill", "remove");
    let timeline = read(&with(vec![own.clone()]));
    let mut playing = Playing::default();
    playing.next(&timeline, 0.0);
    assert!(at(&timeline, &playing, 1.0).turn > 100.0);
    assert_eq!(at(&timeline, &playing, 3.0).turn, 0.0);

    let node = own.node.child_mut("cTn").unwrap();
    node.set("fill", "hold");
    node.set("repeatCount", "indefinite");
    let timeline = read(&with(vec![own]));
    assert!(playing.is_moving(&timeline, 500.0));
    assert!(playing.ends(&timeline) < 500.0);
    assert!((at(&timeline, &playing, 101.0).turn - 180.0).abs() < 1.0);
}

#[test]
fn stretching_keeps_the_proportions() {
    let mut slide = with(vec![entry(
        &wish("teeter", None),
        Start::Click,
        0.0,
        Part::Whole,
    )]);
    slide.walk_mut(&mut |e| {
        if e.is("par")
            && e.path(&["cTn"])
                .is_some_and(|n| n.attr("presetID").is_some())
        {
            stretch(e, 1.0, 3.0);
        }
    });
    let timeline = read(&slide);
    assert!((timeline.effects().next().unwrap().pace.length() - 3.0).abs() < 0.01);
}

#[test]
fn unknown_effects_still_do_what_their_steps_say() {
    let timing = r#"<p:timing><p:tnLst><p:par><p:cTn id="1" nodeType="tmRoot"><p:childTnLst>
      <p:seq><p:cTn id="2" nodeType="mainSeq"><p:childTnLst><p:par><p:cTn id="3" fill="hold"><p:stCondLst><p:cond delay="indefinite"/></p:stCondLst><p:childTnLst>
        <p:par><p:cTn id="4" fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst><p:childTnLst>
          <p:par><p:cTn id="5" presetID="999" presetClass="entr" nodeType="clickEffect"><p:stCondLst><p:cond delay="500"/></p:stCondLst><p:childTnLst>
            <p:set><p:cBhvr><p:cTn id="6" dur="1"/><p:tgtEl><p:spTgt spid="4"/></p:tgtEl><p:attrNameLst><p:attrName>style.visibility</p:attrName></p:attrNameLst></p:cBhvr><p:to><p:strVal val="visible"/></p:to></p:set>
            <p:animEffect transition="in" filter="stretch(across)"><p:cBhvr><p:cTn id="7" dur="1000"/><p:tgtEl><p:spTgt spid="4"/></p:tgtEl></p:cBhvr></p:animEffect>
          </p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:seq>
      <p:seq><p:cTn id="8" nodeType="interactiveSeq"><p:stCondLst><p:cond evt="onClick" delay="0"><p:tgtEl><p:spTgt spid="7"/></p:tgtEl></p:cond></p:stCondLst><p:childTnLst><p:par><p:cTn id="9"><p:childTnLst>
        <p:par><p:cTn id="10"><p:childTnLst><p:par><p:cTn id="11" presetClass="mediacall" presetID="2" nodeType="clickEffect"><p:childTnLst><p:cmd type="call" cmd="togglePause"><p:cBhvr><p:cTn id="12" dur="1"/><p:tgtEl><p:spTgt spid="7"/></p:tgtEl></p:cBhvr></p:cmd></p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:seq>
    </p:childTnLst></p:cTn></p:par></p:tnLst></p:timing>"#;
    let timeline = read(&slide(timing));
    let mut playing = Playing::default();
    let step = playing.next(&timeline, 0.0).unwrap();
    assert_eq!(step.length(), 1.5);
    assert!(!at(&timeline, &playing, 0.2).is_visible);
    let half = at(&timeline, &playing, 1.0);
    assert!(
        half.is_visible && (half.opacity - 0.5).abs() < 1e-3,
        "{half:?}"
    );
    let step = playing.trigger(&timeline, &Cause::click("7"), 1.0).unwrap();
    assert_eq!(step.effects[0].command, Some(Command::Toggle));
    assert!(
        playing
            .trigger(&timeline, &Cause::click("4"), 1.0)
            .is_none()
    );
}

#[test]
fn transitions_read_back_as_written() {
    use serde_json::{Map, Value, json};
    for own in transitions() {
        let (name, directions) = (&own.name, own.directions);
        let directions = if directions.is_empty() {
            &[""][..]
        } else {
            directions
        };
        for direction in directions {
            let mut args: Map<String, Value> = Map::new();
            args.insert("type".into(), json!(name));
            args.insert("duration".into(), json!(1.25));
            args.insert("advance_after_seconds".into(), json!(4));
            args.insert("advance_on_click".into(), json!(false));
            if !direction.is_empty() {
                args.insert("direction".into(), json!(direction));
            }
            let args = crate::slides::edit::Args::new(&args);
            let mut slide = slide("<p:timing/>");
            transition::NewTransition::read(&args)
                .unwrap()
                .write(&mut slide)
                .unwrap();
            let found = Transition::read(&slide).unwrap();
            assert_eq!(found.name, *name, "{direction}");
            assert_eq!(found.direction.unwrap_or(""), *direction, "{name}");
            assert_eq!((found.on_click, found.after), (false, Some(4.0)));
            if !matches!(*name, "none" | "cut") {
                assert_eq!(found.duration, 1.25, "{name}");
            }
            let order: Vec<&str> = slide.elements().map(Element::local).collect();
            assert_eq!(order[3], "timing", "{order:?}");
        }
    }
}

/// The same random numbers in every run, each below what is asked for.
fn numbers(mut seed: u64) -> impl FnMut(usize) -> usize {
    move |below| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % below
    }
}

/// XML with other values between some of its quotes, so that most of it stays readable.
fn damaged(good: &str, most: usize, random: &mut impl FnMut(usize) -> usize) -> String {
    const WORDS: [&str; 10] = [
        "-1",
        "indefinite",
        "1e99",
        "NaN",
        "",
        "99999999999999",
        "#ppt_x/0",
        "remove",
        "M E",
        "-2147483648",
    ];
    let mut parts: Vec<String> = good.split('"').map(str::to_owned).collect();
    for _ in 0..random(most) {
        let at = random(parts.len() / 2) * 2 + 1;
        if at < parts.len() && !parts[at - 1].contains("xmlns") {
            parts[at] = WORDS[random(WORDS.len())].to_owned();
        }
    }
    parts.join("\"")
}

#[test]
fn damaged_transitions_never_break() {
    let mut random = numbers(3);
    let all: Vec<_> = transitions().filter(|own| own.name != "none").collect();
    for _ in 0..600 {
        let own = all[random(all.len())];
        let args = serde_json::json!({ "type": own.name, "advance_after_seconds": 2 });
        let args = crate::slides::edit::Args::new(args.as_object().unwrap());
        let mut good = slide("");
        let new = transition::NewTransition::read(&args).unwrap();
        new.write(&mut good).unwrap();
        let Ok(slide) = snippet(&damaged(&good.to_xml(), 8, &mut random)) else {
            continue;
        };
        let Some(found) = Transition::read(&slide) else {
            continue;
        };
        assert!((0.0..=3600.0).contains(&found.duration), "{found:?}");
        assert!(found.after.is_none_or(|s| (0.0..=3600.0).contains(&s)));
        if let Some(TransitionKind::Shade(own)) = found.kind {
            assert!(own.way.0.abs() <= 1 && own.way.1.abs() <= 1, "{own:?}");
        }
    }
}

#[test]
fn damaged_sounds_never_break() {
    let play = || sound::NewSound::Play {
        link: "rId7".into(),
        name: "a \"bell\".wav".into(),
    };
    let mut effect = entry(&wish("fade", None), Start::Click, 0.0, Part::Whole);
    play().set_for_effect(&mut effect.node).unwrap();
    let mut good = with(vec![effect]);
    let own = play().for_transition().unwrap().unwrap();
    let mut transition = Element::new("p:transition");
    transition.push(own);
    good.push(transition);
    let whole = read(&good);
    let heard = whole.effects().next().unwrap().sound.clone();
    assert_eq!(heard, Transition::read(&good).unwrap().sound);
    let good = good.to_xml();
    let mut random = numbers(11);
    let mut heard = 0;
    for _ in 0..600 {
        let Ok(slide) = snippet(&damaged(&good, 12, &mut random)) else {
            continue;
        };
        let timeline = read(&slide);
        let own = timeline.effects().filter_map(|e| e.sound.clone());
        for sound in own.chain(Transition::read(&slide).and_then(|t| t.sound)) {
            heard += 1;
            let media = sound.media();
            assert!(media.is_none_or(|m| (0.0..=1.0).contains(&m.volume)));
        }
    }
    assert!(heard > 100, "{heard}");
}

#[test]
fn a_random_transition_can_become_any_other() {
    let mut names = std::collections::HashSet::new();
    let mut random = numbers(5);
    for _ in 0..4000 {
        let kind = TransitionKind::Random.settled(random(1 << 30) as u64);
        assert_ne!(kind, TransitionKind::Random);
        names.insert(std::mem::discriminant(&kind));
        if let TransitionKind::Shade(own) = kind {
            assert!(ShadeKind::Airplane as usize <= own.kind as usize);
        }
    }
    // All but the cut, the morph, and the random one itself.
    assert_eq!(names.len(), 8);
}

#[test]
fn damaged_timing_never_breaks() {
    let list = EFFECTS
        .iter()
        .map(|k| entry(&wish(k.name, None), Start::After, 0.0, Part::Whole));
    let good = with(list.collect()).to_xml();
    let mut random = numbers(7);
    let mut parsed = 0;
    for _ in 0..400 {
        let Ok(slide) = snippet(&damaged(&good, 40, &mut random)) else {
            continue;
        };
        parsed += 1;
        let timeline = read(&slide);
        let mut playing = Playing::default();
        let mut now = 0.0;
        while playing.next(&timeline, now).is_some() {
            for _ in 0..4 {
                now += 0.7;
                let pose = at(&timeline, &playing, now);
                let all = [
                    pose.opacity,
                    pose.shift.0,
                    pose.shift.1,
                    pose.scale.0,
                    pose.scale.1,
                    pose.turn,
                ];
                assert!(all.iter().all(|n| n.is_finite()), "{pose:?}");
            }
        }
        let effects: Vec<&Effect> = timeline.steps.iter().flat_map(|s| &s.effects).collect();
        if let Some(own) = sequence(&slide, None)
            && let Ok(list) = entries(own, &effects)
        {
            put_entries(&mut slide.clone(), None, list).unwrap();
        }
    }
    assert!(parsed > 300, "{parsed}");
}
