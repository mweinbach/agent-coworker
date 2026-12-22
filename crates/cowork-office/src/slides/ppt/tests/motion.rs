//! Animations of both kinds: the time steps of PowerPoint 2002 and later, and the single effects of
//! the versions before it.

use super::*;
use crate::slides::stage::Piece;
use crate::slides::xml::snippet;

const PAR: u32 = 0;
const SEQ: u32 = 1;
const CHANGE: u32 = 3;
const FOREVER: u32 = u32::MAX;

fn value(number: u16, kind: u8, data: &[u8]) -> Vec<u8> {
    let mut out = vec![kind];
    out.extend(data);
    atom_of(0xf142, number, &out)
}

fn int(number: u16, v: u32) -> Vec<u8> {
    value(number, 1, &v.to_le_bytes())
}

fn float(number: u16, v: f32) -> Vec<u8> {
    value(number, 2, &v.to_le_bytes())
}

fn words_of(number: u16, v: &str) -> Vec<u8> {
    let mut data = wide(v);
    data.extend([0, 0]);
    value(number, 3, &data)
}

/// A time step. A fill of 3 holds what the step did.
fn step(kind: u32, fill: u32, length: Option<u32>, items: &[Vec<u8>]) -> Vec<u8> {
    let flags = 8 | u32::from(fill != 0) | u32::from(length.is_some()) << 4;
    let atom = atom(
        0xf127,
        &longs(&[0, 0, kind, fill, 0, 0, length.unwrap_or(0), flags]),
    );
    list_of(0xf144, 1, &[&[atom], items].concat())
}

fn settings(items: &[Vec<u8>]) -> Vec<u8> {
    list(0xf13d, items)
}

/// A condition: its kind of list, what it is about, the event, a number, and a delay.
fn when(kind: u16, of: u32, event: u32, id: u32, delay: u32, more: &[Vec<u8>]) -> Vec<u8> {
    let atom = atom(0xf128, &longs(&[of, event, id, delay]));
    list_of(0xf125, kind, &[&[atom], more].concat())
}

fn after(delay: u32) -> Vec<u8> {
    when(1, 0, 0, 0, delay, &[])
}

fn page_target() -> Vec<u8> {
    list(0xf13c, &[atom(0x2b01, &longs(&[1]))])
}

/// A target: a part of a shape, and from where to where in its text.
fn target(part: u32, shape: u32, from: u32, to: u32) -> Vec<u8> {
    list(0xf13c, &[atom(0x2afb, &longs(&[part, 1, shape, from, to]))])
}

/// What a change is about: its target and the names of the properties.
fn about(target: Vec<u8>, names: &[&str]) -> Vec<u8> {
    let flags = if names.is_empty() { 0 } else { 4 };
    let names: Vec<Vec<u8>> = names.iter().map(|n| words_of(0, n)).collect();
    list(
        0xf12a,
        &[
            atom(0xf133, &longs(&[flags, 0, 0, 0])),
            list_of(0xf13e, 1, &names),
            target,
        ],
    )
}

/// The change that makes a shape visible.
fn show(target: Vec<u8>) -> Vec<u8> {
    let set = list(
        0xf131,
        &[
            atom(0xf13a, &longs(&[3, 1])),
            words_of(1, "visible"),
            about(target, &["style.visibility"]),
        ],
    );
    step(CHANGE, 3, Some(1), &[set, after(0)])
}

/// An effect with its number, kind, and direction, what starts it, and its changes.
fn effect(preset: [u32; 3], role: u32, items: &[Vec<u8>]) -> Vec<u8> {
    let head = settings(&[
        int(9, preset[0]),
        int(10, preset[2]),
        int(11, preset[1]),
        int(19, 0),
        int(20, role),
    ]);
    step(PAR, 3, None, &[&[head, after(0)], items].concat())
}

/// The whole tree around one effect that a click starts.
fn on_click(effects: &[Vec<u8>]) -> Vec<u8> {
    let group = step(PAR, 3, None, &[&[after(0)], effects].concat());
    let click = step(PAR, 3, None, &[after(FOREVER), group]);
    let main = step(
        SEQ,
        0,
        Some(FOREVER),
        &[
            settings(&[int(20, 4)]),
            atom(0xf141, &longs(&[1, 1, 0, 0, 3])),
            when(3, 1, 9, 0, 0, &[page_target()]),
            when(4, 1, 10, 0, 0, &[page_target()]),
            click,
        ],
    );
    root(&[main])
}

fn root(items: &[Vec<u8>]) -> Vec<u8> {
    let head = settings(&[int(20, 9)]);
    let atom = atom(0xf127, &longs(&[0, 3, PAR, 0, 0, 0, FOREVER, 0x1a]));
    list_of(0xf144, 1, &[&[atom, head], items].concat())
}

/// Letters of a shape that fade in on a click.
pub fn fades(shape: u32, from: u32, to: u32) -> Vec<u8> {
    let letters = || target(2, shape, from, to);
    let fade = list(
        0xf12d,
        &[
            atom(0xf136, &longs(&[3, 0])),
            words_of(1, "fade"),
            about(letters(), &[]),
        ],
    );
    let fade = step(CHANGE, 0, Some(500), &[fade]);
    on_click(&[effect([10, 1, 0], 1, &[show(letters()), fade])])
}

/// Text that comes in paragraph by paragraph.
pub fn builds(shape: u32) -> Vec<u8> {
    let mut how = longs(&[1, 1]);
    how.extend([0; 8]);
    list(
        0x2b02,
        &[list(
            0x2b08,
            &[
                atom(0x2b03, &longs(&[1, 0, shape, 0x101])),
                atom(0x2b09, &how),
            ],
        )],
    )
}

/// The settings of an older effect: flags and sound, the order, then the build, effect, direction,
/// and what follows, and the parts that text comes in by.
pub fn info(flags: [u32; 2], order: i16, effect: [u8; 4], parts: u8) -> Vec<u8> {
    let mut data = longs(&[0xfe00_80ff, flags[0], flags[1], 750]);
    data.extend(shorts(&[order, 1]));
    data.extend(effect);
    data.extend([parts, 0, 0, 0]);
    list(4116, &[atom_of(4081, 0, &data)])
}

pub fn sounds() -> Vec<u8> {
    let mut wave = b"RIFF\x24\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
    wave.extend(longs(&[8_000, 8_000]));
    wave.extend(b"\x01\0\x08\0data\0\0\0\0");
    let ding = [
        string(0, "ding.wav"),
        string(1, ".wav"),
        string(2, "1"),
        atom(2023, &wave),
    ];
    list_of(2020, 5, &[atom(2021, &longs(&[1])), list(2022, &ding)])
}

/// Words with a level for each paragraph.
fn leveled(paragraphs: &[(&str, u16)]) -> Vec<Vec<u8>> {
    let all: Vec<&str> = paragraphs.iter().map(|p| p.0).collect();
    let mut style = Vec::new();
    for (words, level) in paragraphs {
        style.extend(longs(&[words.len() as u32 + 1]));
        style.extend(level.to_le_bytes());
        style.extend(longs(&[0]));
    }
    let all = all.join("\r");
    style.extend(longs(&[all.len() as u32 + 1, 0]));
    words("Plan", &all, &style)
}

/// The timing of a slide with a title and three paragraphs, and what was left out.
fn timed(items: &[Vec<u8>]) -> (String, Vec<String>) {
    let made = page_with(
        256,
        1,
        leveled(&[("One", 0), ("More", 1), ("Two", 0)]),
        &placeholders(),
        vec![extension("___PPT10", items)],
    );
    let (deck, notes) = open(&file(vec![made]));
    (timing(&deck), notes)
}

fn timing(deck: &Deck) -> String {
    let xml = source(deck, "ppt/slides/slide1.xml");
    let Some(at) = xml.find("<p:timing>") else {
        return String::new();
    };
    assert_ids(&xml[at..]);
    xml[at..].trim_end_matches("</p:sld>").to_owned()
}

/// Every step needs a number of its own, and may only wait for one that is there.
fn assert_ids(xml: &str) {
    let numbers = |before: &str| -> Vec<u32> {
        let ends = xml.split(before).skip(1);
        ends.map(|s| s.split('"').next().unwrap().parse().unwrap())
            .collect()
    };
    let mut ids = numbers(r#"<p:cTn id=""#);
    let count = ids.len();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), count, "{xml}");
    assert!(
        numbers(r#"<p:tn val=""#).iter().all(|n| ids.contains(n)),
        "{xml}"
    );
}

#[test]
fn time_steps_become_the_same_steps() {
    let (xml, notes) = timed(&[fades(0x803, 9, 12), builds(0x803)]);
    assert_eq!(notes, Vec::<String>::new());
    // New files have the same tree for text that fades in.
    let target = r#"<p:tgtEl><p:spTgt spid="3"><p:txEl><p:pRg st="2" end="2"/></p:txEl></p:spTgt></p:tgtEl>"#;
    let page = r#"<p:tgtEl><p:sldTgt/></p:tgtEl>"#;
    let expected = format!(
        r#"<p:timing><p:tnLst><p:par><p:cTn id="1" dur="indefinite" restart="never" nodeType="tmRoot"><p:childTnLst><p:seq concurrent="1" nextAc="seek"><p:cTn id="2" dur="indefinite" nodeType="mainSeq"><p:childTnLst><p:par><p:cTn id="3" fill="hold"><p:stCondLst><p:cond delay="indefinite"/></p:stCondLst><p:childTnLst><p:par><p:cTn id="4" fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst><p:childTnLst><p:par><p:cTn id="5" presetID="10" presetClass="entr" presetSubtype="0" fill="hold" grpId="0" nodeType="clickEffect"><p:stCondLst><p:cond delay="0"/></p:stCondLst><p:childTnLst><p:set><p:cBhvr><p:cTn id="6" dur="1" fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst></p:cTn>{target}<p:attrNameLst><p:attrName>style.visibility</p:attrName></p:attrNameLst></p:cBhvr><p:to><p:strVal val="visible"/></p:to></p:set><p:animEffect transition="in" filter="fade"><p:cBhvr><p:cTn id="7" dur="500"/>{target}</p:cBhvr></p:animEffect></p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn><p:prevCondLst><p:cond evt="onPrev" delay="0">{page}</p:cond></p:prevCondLst><p:nextCondLst><p:cond evt="onNext" delay="0">{page}</p:cond></p:nextCondLst></p:seq></p:childTnLst></p:cTn></p:par></p:tnLst><p:bldLst><p:bldP spid="3" grpId="0" uiExpand="1" build="p" bldLvl="1"/></p:bldLst></p:timing>"#
    );
    let read = |xml: &str| snippet(xml).unwrap();
    assert_eq!(read(&xml), read(&expected));
}

/// One change to the title, as an effect that a click starts.
fn changed(kind: u16, head: &[u32], items: &[Vec<u8>], names: &[&str]) -> String {
    let title = || target(0, 0x802, u32::MAX, u32::MAX);
    let mut parts = vec![atom(kind + 9, &longs(head))];
    parts.extend(items.iter().cloned());
    parts.push(about(title(), names));
    let change = step(CHANGE, 3, Some(2_000), &[list(kind, &parts)]);
    let (xml, notes) = timed(&[on_click(&[effect([6, 3, 0], 1, &[change])])]);
    assert_eq!(notes, Vec::<String>::new());
    xml
}

#[test]
fn every_kind_of_change_comes_along() {
    let f = |v: f32| v.to_bits();
    let has = |xml: String, part: &str| assert!(xml.contains(part), "{part}\n{xml}");

    let grow = changed(
        0xf130,
        &[1, f(150.), f(50.), 0, 0, 0, 0, 1],
        &[],
        &["ScaleX", "ScaleY"],
    );
    has(grow, r#"<p:by x="150000" y="50000"/></p:animScale>"#);
    let spin = changed(0xf12f, &[1, f(90.), 0, 0, 0], &[], &["r"]);
    has(spin, r#"<p:animRot by="5400000">"#);
    let path = changed(
        0xf12e,
        &[0x18, 0, 0, 0, 0, 0, 0, 2],
        &[words_of(1, "M 0 0 L 0.25 0 E")],
        &[],
    );
    has(
        path,
        r#"<p:animMotion origin="layout" path="M 0 0 L 0.25 0 E" pathEditMode="relative">"#,
    );
    let color = changed(
        0xf12c,
        &[4, 0, 0, 0, 0, 0, 0, 0, 0, 2, 5, 0, 0],
        &[],
        &["fillcolor"],
    );
    has(color, r#"<p:to><a:schemeClr val="accent2"/></p:to>"#);
    let command = changed(0xf132, &[3, 1], &[words_of(1, "playFrom(0)")], &[]);
    has(command, r#"<p:cmd type="call" cmd="playFrom(0)">"#);
    let filled = changed(0xf131, &[1, 0], &[words_of(1, "#FF8000")], &["fillcolor"]);
    has(
        filled,
        r#"<p:to><p:clrVal><a:srgbClr val="FF8000"/></p:clrVal></p:to>"#,
    );
    let point = |time: u32| atom(0xf143, &longs(&[time]));
    let points = list(
        0xf13f,
        &[
            point(0),
            words_of(0, "0-#ppt_w/2"),
            point(1_000),
            float(0, 0.5),
            words_of(1, "#ppt_x*$"),
        ],
    );
    let slide = changed(0xf12b, &[1, 0x38, 1], &[points], &["ppt_x"]);
    has(
        slide.clone(),
        r##"<p:tav tm="0"><p:val><p:strVal val="0-#ppt_w/2"/></p:val></p:tav><p:tav tm="100000" fmla="#ppt_x*$"><p:val><p:fltVal val="0.5"/></p:val></p:tav>"##,
    );
    has(slide, r#"<p:anim calcmode="lin" valueType="num">"#);
}

#[test]
fn a_sound_starts_with_its_effect() {
    let title = || target(0, 0x802, u32::MAX, u32::MAX);
    let sound = list(0xf13c, &[atom(0x2afb, &longs(&[3, 2, 1, 0, 0]))]);
    let sub = list_of(
        0xf145,
        1,
        &[
            atom(0xf127, &longs(&[0, 0, 4, 0, 0, 0, 0, 8])),
            settings(&[int(2, 1), int(5, 0)]),
            sound,
            when(1, 2, 3, 5, 0, &[]),
        ],
    );
    let tree = on_click(&[effect([1, 1, 0], 1, &[sub, show(title())])]);
    let slide = page_with(
        256,
        1,
        words("Plan", "One", &[]),
        &placeholders(),
        vec![extension("___PPT10", &[tree])],
    );
    let mut made = file(vec![slide]);
    made.extra = vec![sounds()];
    let (deck, notes) = open(&made);
    assert_eq!(notes, Vec::<String>::new());
    let xml = timing(&deck);
    assert!(
        xml.contains(r#"<p:subTnLst><p:audio><p:cMediaNode><p:cTn display="0" masterRel="sameClick"><p:stCondLst><p:cond evt="begin" delay="0"><p:tn val="5"/></p:cond></p:stCondLst></p:cTn><p:tgtEl><p:sndTgt r:embed="#),
        "{xml}"
    );
    assert!(deck.package.bytes("ppt/media/audio1.wav").is_ok());
}

#[test]
fn steps_for_missing_shapes_are_dropped() {
    let lost = "Some animations were too unusual to keep.";
    let (xml, notes) = timed(&[fades(0x999, 0, 3)]);
    assert_eq!(xml, "");
    assert_eq!(notes, [lost]);
    // The other effect of the same click stays.
    let shape = |id| target(0, id, u32::MAX, u32::MAX);
    let effects = [0x999, 0x802].map(|id| effect([1, 1, 0], 1, &[show(shape(id))]));
    let (xml, notes) = timed(&[on_click(&effects)]);
    assert_eq!(xml.matches("spTgt spid").count(), 1, "{xml}");
    assert_eq!(notes, [lost]);
    // A step that waits for one that is not there would stop PowerPoint from opening the file.
    let waits = step(
        PAR,
        3,
        None,
        &[when(1, 2, 4, 77, 0, &[]), show(shape(0x802))],
    );
    let (xml, notes) = timed(&[on_click(&[waits])]);
    assert_eq!(xml, "");
    assert_eq!(notes, [lost]);
    // No animations at all are nothing to talk about.
    assert_eq!(timed(&[root(&[])]), (String::new(), Vec::new()));
}

#[test]
fn steps_inside_steps_a_thousand_times_are_cut_off() {
    let mut inner = show(target(0, 0x802, u32::MAX, u32::MAX));
    for _ in 0..1_000 {
        inner = step(PAR, 3, None, &[inner]);
    }
    let (xml, notes) = timed(&[root(&[inner])]);
    assert_eq!((xml.as_str(), notes.len()), ("", 1));
}

#[test]
fn a_master_keeps_its_animations_and_their_patterns() {
    let mut main = master();
    let whole = || target(0, 0x403, u32::MAX, u32::MAX);
    let mut how = longs(&[1, 1]);
    how.extend([0; 8]);
    let pattern = effect([1, 1, 0], 1, &[show(whole())]);
    let build = list(
        0x2b02,
        &[list(
            0x2b08,
            &[
                atom(0x2b03, &longs(&[1, 0, 0x403, 0])),
                atom(0x2b09, &how),
                atom(0x2b0a, &longs(&[1])),
                pattern.clone(),
            ],
        )],
    );
    let tag = extension("___PPT10", &[on_click(&[pattern]), build]);
    main.record.extend(&tag);
    let length = (main.record.len() - 8) as u32;
    main.record[4..8].copy_from_slice(&length.to_le_bytes());
    let mut made = file(vec![page(
        256,
        1,
        words("Plan", "One", &[]),
        &placeholders(),
    )]);
    made.masters = vec![main];
    let (deck, notes) = open(&made);
    assert_eq!(notes, Vec::<String>::new());
    let xml = source(&deck, "ppt/slideMasters/slideMaster1.xml");
    assert!(
        xml.contains(r#"</p:sldLayoutIdLst><p:timing><p:tnLst>"#),
        "{xml}"
    );
    assert!(
        xml.contains(r#"<p:tmplLst><p:tmpl lvl="1"><p:tnLst><p:par><p:cTn id="#),
        "{xml}"
    );
    assert_ids(&xml);
}

/// The timing of a slide whose title and text have older effects.
fn older(title: Vec<u8>, body: Vec<u8>) -> (Deck, String, Vec<String>) {
    let slide = page(
        256,
        1,
        leveled(&[("One", 0), ("More", 1), ("", 0), ("Two", 0)]),
        &placeholders_with(vec![title], vec![body]),
    );
    let mut made = file(vec![slide]);
    made.extra = vec![sounds()];
    let (deck, notes) = open(&made);
    let xml = timing(&deck);
    (deck, xml, notes)
}

#[test]
fn older_effects_become_time_steps() {
    // The text comes in first, by its top level. The title follows by itself with a sound.
    let (deck, xml, notes) = older(
        info([0x14, 1], 2, [1, 12, 0, 3], 2),
        info([0, 0], 1, [2, 2, 1, 1], 0),
    );
    assert_eq!(notes, Vec::<String>::new());
    let find = |part: &str| {
        xml.find(part)
            .unwrap_or_else(|| panic!("no {part} in\n{xml}"))
    };
    let count = |part: &str| xml.matches(part).count();
    // Two clicks: the first paragraph with the one below it, then the last. The empty one is skipped.
    assert_eq!(count(r#"nodeType="clickEffect""#), 2, "{xml}");
    assert_eq!(count(r#"nodeType="withEffect""#), 1, "{xml}");
    assert_eq!(count(r#"nodeType="afterEffect""#), 1, "{xml}");
    let paragraph = |n| find(&format!(r#"<p:pRg st="{n}" end="{n}"/>"#));
    assert!(paragraph(0) < paragraph(1) && paragraph(1) < paragraph(3));
    assert!(!xml.contains(r#"<p:pRg st="2""#), "{xml}");
    assert!(paragraph(3) < find(r#"<p:spTgt spid="2">"#));
    find(r#"presetID="3" presetClass="entr" presetSubtype="10""#);
    find(r#"filter="blinds(horizontal)""#);
    find(r#"presetID="2" presetClass="entr" presetSubtype="8""#);
    find(r##"<p:tav tm="0"><p:val><p:strVal val="0-#ppt_w/2"/></p:val></p:tav>"##);
    find(r#"<p:iterate type="lt">"#);
    // The title waits for the end of the blinds and three quarters of a second more.
    find(r#"<p:cond delay="500"/>"#);
    find(r#"<p:cond delay="750"/>"#);
    find(r#"masterRel="nextClick" afterEffect="1""#);
    find(r#"<p:to><a:srgbClr val="FF8000"/></p:to></p:animClr>"#);
    find(r#"<p:strVal val="hidden"/>"#);
    find(r#"name="ding.wav""#);
    find(r#"<p:bldP spid="3" grpId="0" build="p" bldLvl="1"#);

    // The editor takes the steps of a deleted shape out again.
    let mut deck = deck;
    let gone = json!([{ "op": "delete_shape", "slide": 1, "shape": "3" }]);
    deck.edit(gone.as_array().unwrap(), &Default::default())
        .unwrap();
    let deck = Deck::open(&deck.save().unwrap()).unwrap();
    assert_sound(&deck);
    let xml = timing(&deck);
    assert!(!xml.contains(r#"spid="3""#), "{xml}");
    assert!(xml.contains(r#"spid="2""#), "{xml}");
}

#[test]
fn every_older_effect_has_a_new_one() {
    let turns: [(u8, &[u8]); 20] = [
        (0, &[0, 1, 2]),
        (1, &[0]),
        (2, &[0, 1]),
        (3, &[0, 1]),
        (5, &[0]),
        (6, &[0]),
        (8, &[0, 1]),
        (9, &[4, 5, 6, 7]),
        (10, &[0, 1, 2, 3]),
        (11, &[0, 1]),
        (12, &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13]),
        (12, &[14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26]),
        (12, &[27, 28]),
        (13, &[0, 1, 2, 3]),
        (14, &[0, 1, 2]),
        (17, &[0]),
        (18, &[0]),
        (19, &[0]),
        (26, &[1, 2, 3, 4, 8]),
        (27, &[0]),
    ];
    for (effect, turns) in turns {
        for turn in turns {
            let title = info([0, 0], 1, [1, effect, *turn, 0], 0);
            let body = info([0, 0], 2, [0, effect, *turn, 0], 0);
            let (_, xml, notes) = older(title, body);
            assert_eq!(notes, Vec::<String>::new(), "{effect} {turn}");
            assert!(xml.contains(r#"presetClass="entr""#), "{effect} {turn}");
            // A shape without a build does not move.
            assert!(!xml.contains(r#"spid="3""#), "{xml}");
        }
    }
    // One that PowerPoint never had shows the shape and says so.
    let (_, xml, notes) = older(
        info([0, 0], 1, [1, 99, 0, 0], 0),
        info([0, 0], 2, [0, 0, 0, 0], 0),
    );
    assert!(xml.contains(r#"presetID="1""#), "{xml}");
    assert_eq!(notes.len(), 1);
}

#[test]
fn shapes_do_what_their_master_does() {
    let like_master = || info([0, 0], -2, [0xfe, 0, 0, 0], 0);
    let still = || info([0, 0], 1, [0, 0, 0, 0], 0);
    let made = |body: Vec<u8>, master: Option<Vec<u8>>, line: Vec<Vec<u8>>| {
        let slide = page(
            256,
            1,
            leveled(&[("One", 0), ("More", 1), ("", 0), ("Two", 0)]),
            &placeholders_with(vec![info([0, 0], 1, [1, 10, 2, 0], 0)], vec![body]),
        );
        let mut made = file(vec![slide]);
        made.masters = vec![master_with(master.into_iter().collect(), line)];
        let (deck, notes) = open(&made);
        assert_eq!(notes, Vec::<String>::new());
        deck
    };
    // The text wipes in by paragraph as the master says, before what the slide does itself.
    let wipe = || info([0, 0], 3, [2, 10, 3, 0], 0);
    let deck = made(like_master(), Some(wipe()), Vec::new());
    let xml = timing(&deck);
    assert_eq!(xml.matches(r#"nodeType="clickEffect""#).count(), 3, "{xml}");
    assert_eq!(xml.matches(r#"filter="wipe(up)""#).count(), 3, "{xml}");
    assert!(xml.find("wipe(up)") < xml.find("wipe(left)"), "{xml}");
    assert!(xml.contains(r#"<p:bldP spid="3" grpId="0" build="p" bldLvl="1"#));
    // The master has it only for the slides, where it would run twice otherwise.
    let master = source(&deck, "ppt/slideMasters/slideMaster1.xml");
    assert!(!master.contains("<p:timing>"), "{master}");

    // A shape that says no, or a master that has nothing to say.
    for (own, master) in [(still(), Some(wipe())), (like_master(), None)] {
        let xml = timing(&made(own, master, Vec::new()));
        assert!(!xml.contains(r#"spid="3""#), "{xml}");
    }

    // The master's own line comes in on every slide, and on it first.
    let grows = info([0x4, 0], 1, [1, 12, 22, 0], 0);
    let deck = made(still(), None, vec![grows]);
    let master = source(&deck, "ppt/slideMasters/slideMaster1.xml");
    assert!(master.contains(r#"presetID="17""#), "{master}");
    let stage = deck.stage("ppt/slides/slide1.xml", 1, true).unwrap();
    let moving: Vec<&str> = stage.timeline.effects().map(|e| e.shape.as_str()).collect();
    assert_eq!(moving.len(), 2);
    assert!(moving[0].starts_with("master:"), "{moving:?}");
    let is_line = |p: &&Piece| matches!(p, Piece::Moves(a) if a.shape.id == moving[0]);
    assert_eq!(stage.pieces.iter().filter(is_line).count(), 1);
    assert_eq!(stage.own.effects().count(), 1);
}

#[test]
fn a_random_effect_is_one_of_the_others() {
    let random = |order| info([0, 0], order, [1, 1, 0, 0], 0);
    let (_, xml, notes) = older(random(1), random(2));
    assert_eq!(notes, Vec::<String>::new());
    let presets: Vec<&str> = xml.split(r#"presetID=""#).skip(1).collect();
    assert_eq!(presets.len(), 2, "{xml}");
    assert_ne!(presets[0][..2], presets[1][..2], "{xml}");
}
