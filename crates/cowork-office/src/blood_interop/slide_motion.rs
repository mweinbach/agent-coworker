//! Fixtures for `blood/slide_motion`, see [`super`].
//!
//! Slides are put into a deck as they are, or changed by operations, and the results say what moves on them and where it
//! is at several times. The Blood tests make the damaged versions of a slide again with the same random numbers, so only
//! their results are kept.

use serde_json::{Map, Value, json};

use super::expect;
use crate::render::{Color, Rect};
use crate::slides::{
    Cause, Command, Deck, EFFECTS, Edge, Effect, Files, Filter, MediaFile, Paint, Part, Piece,
    Playing, Pose, ReadOptions, Region, Row, Sound, Spot, Step, Style, Timeline, Tint, Transition,
    TransitionKind, captions, create, probe, transitions,
};

const AREA: &str = "slide_motion";
const BASE: Rect = Rect {
    x: 0.3,
    y: 0.4,
    w: 0.25,
    h: 0.2,
};
const XMLNS: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main""#;
/// The text of shape 4, a paragraph for each line.
const TEXT: &str = "One underlined word\n\nTwo – déjà vu";

/// A slide with a text, a filled shape and a line, and more after its content.
fn slide(more: &str) -> String {
    let frame = |y: u32| {
        format!(
            r#"<a:xfrm><a:off x="1000000" y="{y}"/><a:ext cx="3000000" cy="1000000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom>"#
        )
    };
    let lines: String = TEXT
        .split('\n')
        .map(|line| match line {
            "" => "<a:p/>".to_owned(),
            line => format!("<a:p><a:r><a:t>{line}</a:t></a:r></a:p>"),
        })
        .collect();
    let (first, second, third) = (frame(500_000), frame(2_000_000), frame(4_000_000));
    format!(
        r#"<p:sld {XMLNS}><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/><p:sp><p:nvSpPr><p:cNvPr id="4" name="Text"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr>{first}</p:spPr><p:txBody><a:bodyPr/>{lines}</p:txBody></p:sp><p:sp><p:nvSpPr><p:cNvPr id="7" name="Box"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr>{second}<a:solidFill><a:srgbClr val="336699"/></a:solidFill></p:spPr><p:txBody><a:bodyPr/><a:p><a:r><a:t>Box</a:t></a:r></a:p></p:txBody></p:sp><p:cxnSp><p:nvCxnSpPr><p:cNvPr id="9" name="Line"/><p:cNvCxnSpPr/><p:nvPr/></p:nvCxnSpPr><p:spPr>{third}</p:spPr></p:cxnSp></p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr>{more}</p:sld>"#
    )
}

/// A deck with one blank slide, and the part of that slide.
fn blank() -> (Deck, String) {
    let spec = json!({ "title": "Motion", "slides": [{ "layout": "blank" }] });
    let mut deck = create(spec.as_object().unwrap(), &Files::new()).unwrap().0;
    // It would hold the time.
    let core = deck.package.bytes("docProps/core.xml").unwrap();
    let core = String::from_utf8(core.to_vec()).unwrap();
    let (head, _) = core.split_once("<dcterms:created").unwrap();
    let core = format!("{head}</cp:coreProperties>");
    deck.package.put_bytes("docProps/core.xml", core.into());
    let part = deck.slides().unwrap()[0].part.clone();
    (deck, part)
}

fn source(deck: &Deck, part: &str) -> String {
    String::from_utf8(deck.package.bytes(part).unwrap().to_vec()).unwrap()
}

/// What comes after the content of a slide, where transitions and timing are.
fn tail(slide: &str) -> String {
    let (_, tail) = slide.split_once("</p:clrMapOvr>").unwrap();
    tail.strip_suffix("</p:sld>").unwrap().to_owned()
}

/// Numbers with five places. JSON has none without an end.
fn short(value: impl Into<f64>) -> Value {
    let value = value.into();
    if value.is_finite() {
        json!((value * 1e5).round() / 1e5)
    } else {
        json!("endless")
    }
}

fn text(value: impl Into<f64>) -> String {
    let value = (value.into() * 1e5).round() / 1e5;
    format!("{}", if value == 0.0 { 0.0 } else { value })
}

/// Results with one of them on each line.
fn lines(name: &str, all: &[Value]) {
    let all: Vec<String> = all.iter().map(Value::to_string).collect();
    expect(AREA, name, format!("[\n{}\n]\n", all.join(",\n")));
}

fn part_text(part: Part) -> String {
    match part {
        Part::Whole => "whole".into(),
        Part::Body => "body".into(),
        Part::Paragraphs(from, to) => format!("p {from} {to}"),
        Part::Letters(from, to) => format!("l {from} {to}"),
    }
}

fn file_text(file: &MediaFile) -> String {
    match file {
        MediaFile::Inside(part) => format!("inside {part}"),
        MediaFile::Linked(link) => format!("linked {link}"),
        MediaFile::Online(link) => format!("online {link}"),
        MediaFile::Missing => "missing".into(),
    }
}

fn sound_value(sound: Option<&Sound>) -> Value {
    match sound {
        None => Value::Null,
        Some(Sound::Stop) => json!("stop"),
        Some(Sound::Play {
            link,
            file,
            name,
            loops,
            volume,
        }) => json!([link, file_text(file), name, loops, short(*volume)]),
    }
}

fn command_text(command: Command) -> String {
    match command {
        Command::Play { from } => format!("play {}", text(from)),
        Command::Toggle => "toggle".into(),
        Command::Pause => "pause".into(),
        Command::Resume => "resume".into(),
        Command::Stop => "stop".into(),
    }
}

fn effect_value(effect: &Effect) -> Value {
    let row = Row {
        effects: vec![effect],
        trigger: None,
    };
    let kind = row.kind().map(|(kind, way)| format!("{} {way}", kind.name));
    let pace = &effect.pace;
    let spread = effect.spread.map(|own| {
        json!([
            own.unit.name(),
            short(own.gap),
            own.is_backwards,
            short(own.extra())
        ])
    });
    json!([
        effect.shape,
        part_text(effect.part),
        effect.class.name(),
        effect.preset,
        effect.subtype,
        kind,
        effect.start.name(),
        short(effect.begin),
        short(effect.delay),
        [
            short(pace.duration),
            short(pace.repeat),
            json!(pace.reverses),
            short(pace.speed_up),
            short(pace.slow_down)
        ],
        spread,
        short(effect.bounce),
        effect.rewinds,
        effect.until_click,
        effect.command.map(command_text),
        sound_value(effect.sound.as_ref()),
        short(effect.length()),
    ])
}

fn steps_value(steps: &[Step]) -> Value {
    let step = |step: &Step| -> Value { step.effects.iter().map(effect_value).collect() };
    steps.iter().map(step).collect()
}

fn timeline_value(timeline: &Timeline) -> Value {
    let triggers = timeline.triggers.iter();
    let triggers =
        triggers.map(|own| json!([own.cause.shape, own.cause.bookmark, steps_value(&own.steps)]));
    json!({
        "itself": timeline.starts_itself,
        "steps": steps_value(&timeline.steps),
        "triggers": triggers.collect::<Vec<_>>(),
    })
}

fn edge_text(edge: Edge) -> &'static str {
    match edge {
        Edge::Left => "left",
        Edge::Right => "right",
        Edge::Top => "top",
        Edge::Bottom => "bottom",
    }
}

fn numbers(all: &[f32]) -> String {
    let all: Vec<String> = all.iter().map(|n| text(*n)).collect();
    all.join(" ")
}

fn region_text(region: &Region) -> String {
    let rect = |r: &Rect| numbers(&[r.x, r.y, r.w, r.h]);
    match region {
        Region::Whole(opacity) => format!("whole {}", text(*opacity)),
        Region::Soft(edge, share) => format!("soft {} {}", edge_text(*edge), text(*share)),
        Region::Rect(r) => format!("rect {}", rect(r)),
        Region::Ellipse(r) => format!("ellipse {}", rect(r)),
        Region::AroundEllipse(r) => format!("around {}", rect(r)),
        Region::Cut(r, cuts) => {
            let cuts: Vec<String> = cuts.iter().map(|c| numbers(&[c.0, c.1, c.2])).collect();
            format!("cut {} | {}", rect(r), cuts.join(" | "))
        }
    }
}

/// The parts that can be seen. Of many, only which of some places they cover.
fn mask_text(regions: Option<&Vec<Region>>) -> String {
    let Some(regions) = regions else {
        return String::new();
    };
    if regions.len() <= 4 {
        let all: Vec<String> = regions.iter().map(region_text).collect();
        return format!("[{}]", all.join(", "));
    }
    let mut out = format!("{} regions ", regions.len());
    for row in 0..18u8 {
        for four in 0..8u8 {
            let is_seen = |n: u8| {
                let x = (f32::from(four * 4 + n) + 0.47) / 32.0;
                let y = (f32::from(row) + 0.43) / 18.0;
                regions.iter().any(|r| r.contains(x, y))
            };
            let bits = (0..4).fold(0, |bits, n| bits * 2 + u32::from(is_seen(n)));
            out.push(char::from_digit(bits, 16).unwrap());
        }
    }
    out
}

fn styles_text(styles: &[Style]) -> String {
    let all = styles.iter().map(|style| match style {
        Style::Bold(on) => format!("bold {on}"),
        Style::Italic(on) => format!("italic {on}"),
        Style::Underline(on) => format!("underline {on}"),
        Style::Size(size) => format!("size {}", text(*size)),
        Style::Font(name) => format!("font {name}"),
    });
    all.collect::<Vec<_>>().join(" ")
}

fn color_text(c: Color) -> String {
    format!("{} {} {} {}", c.r, c.g, c.b, c.a)
}

fn tint_text(tint: Tint) -> String {
    match tint {
        Tint::To(color) => format!("to {}", color_text(color)),
        Tint::By(turn, saturation, light) => format!("by {}", numbers(&[turn, saturation, light])),
        Tint::Add(r, g, b) => format!("add {}", numbers(&[r, g, b])),
    }
}

fn paint_text(paint: Paint) -> &'static str {
    match paint {
        Paint::Fill => "fill",
        Paint::Line => "line",
        Paint::Text => "text",
    }
}

fn pose_text(pose: &Pose) -> String {
    let mut out = format!(
        "{} {}",
        u8::from(pose.is_visible),
        numbers(&[
            pose.opacity,
            pose.shift.0,
            pose.shift.1,
            pose.scale.0,
            pose.scale.1,
            pose.turn,
            pose.lean.0,
            pose.lean.1,
        ])
    );
    let dress = &pose.dress;
    let mut more = vec![mask_text(pose.regions.as_ref()), styles_text(&dress.styles)];
    more.push(match &dress.before {
        Some((styles, share)) => format!("from {} at {}", styles_text(styles), text(*share)),
        None => String::new(),
    });
    for (paint, tint, share) in &dress.colors {
        more.push(format!(
            "{} {} at {}",
            paint_text(*paint),
            tint_text(*tint),
            text(*share)
        ));
    }
    while more.last().is_some_and(String::is_empty) {
        more.pop();
    }
    for one in more {
        out.push_str(" ; ");
        out.push_str(&one);
    }
    out
}

/// The places of some letters of shape 4 with their paragraphs: the first two, some in the middle, and the last.
fn some_spots() -> Vec<(usize, Spot)> {
    let mut all = Vec::new();
    let (mut letter, mut word, mut at) = (0, 0, 0);
    for (n, line) in TEXT.split('\n').enumerate() {
        let mut in_word = false;
        for c in line.chars() {
            if c.is_whitespace() {
                word += usize::from(in_word);
            }
            in_word = !c.is_whitespace();
            if in_word {
                let chars = (at, at);
                all.push((
                    n,
                    Spot {
                        letter,
                        word,
                        chars,
                    },
                ));
                letter += 1;
            }
            at += 1;
        }
        word += usize::from(in_word);
        at += 1;
    }
    let last = all.len() - 1;
    [0, 1, 7, 18, last].map(|i| all[i]).to_vec()
}

/// Every part that an effect moves, and besides those the whole of its shape.
fn parts_of(timeline: &Timeline) -> Vec<(String, Part)> {
    let mut out: Vec<(String, Part)> = Vec::new();
    for effect in effects_of(timeline) {
        for part in [Part::Whole, effect.part] {
            let own = (effect.shape.clone(), part);
            if !matches!(part, Part::Letters(..)) && !out.contains(&own) {
                out.push(own);
            }
        }
        if effect.spread.is_some() && !out.contains(&(effect.shape.clone(), Part::Body)) {
            out.push((effect.shape.clone(), Part::Body));
        }
    }
    out
}

/// Everything at one time. What is as it was drawn is left out.
fn all_poses(timeline: &Timeline, playing: &Playing, now: f64) -> String {
    let mut out = Vec::new();
    let mut add = |name: String, pose: Pose| {
        if pose != Pose::default() {
            out.push(format!("{name}: {}", pose_text(&pose)));
        }
    };
    for (shape, part) in parts_of(timeline) {
        let pose = playing.pose(timeline, (&shape, part), BASE, now);
        add(format!("{shape} {}", part_text(part)), pose);
    }
    let effects = effects_of(timeline);
    let mut own = effects.iter().filter(|e| e.shape == "4");
    if own.any(|e| e.spread.is_some() || matches!(e.part, Part::Letters(..))) {
        for (paragraph, spot) in some_spots() {
            let small = Rect {
                x: 0.3 + spot.letter as f32 * 0.01,
                w: 0.01,
                ..BASE
            };
            let pose = playing.pose_text(timeline, ("4", paragraph), &spot, small, now);
            add(format!("letter {}", spot.letter), pose);
        }
    }
    out.join(" ;; ")
}

fn effects_of(timeline: &Timeline) -> Vec<&Effect> {
    let own = timeline.steps.iter();
    let more = timeline.triggers.iter().flat_map(|t| &t.steps);
    own.chain(more).flat_map(|s| &s.effects).collect()
}

/// Shares of a step at which a slide is looked at.
const TIMES: [f64; 5] = [0.0, 0.13, 0.42, 0.77, 1.01];
const FEW_TIMES: [f64; 4] = [0.0, 0.13, 0.5, 1.01];

fn watch(
    out: &mut Vec<String>,
    timeline: &Timeline,
    playing: &Playing,
    from: f64,
    length: f64,
    times: &[f64],
) {
    for share in times {
        out.push(all_poses(timeline, playing, from + length * share));
    }
    let now = from + length * 0.5;
    out.push(format!(
        "{} {} {} {}",
        playing.done(),
        text(playing.ends(timeline)),
        text(playing.settles(timeline)),
        playing.is_moving(timeline, now)
    ));
}

/// Plays a slide: each step of the main sequence, then what waits for something else, and the last steps back.
fn play(timeline: &Timeline, times: &[f64]) -> Vec<String> {
    let mut playing = Playing::default();
    let mut out = vec![all_poses(timeline, &playing, 0.0)];
    let mut now = 1.0;
    let mut count = 0;
    while let Some(step) = playing.next(timeline, now) {
        let length = f64::from(step.effects.iter().map(Effect::end).fold(0.0, f32::max));
        watch(&mut out, timeline, &playing, now, length, times);
        // Every other step is hurried by the next click.
        now += length * if count % 2 == 0 { 0.4 } else { 1.5 };
        count += 1;
        if count == 6 {
            break;
        }
    }
    let causes: Vec<Cause> = timeline.triggers.iter().map(|t| t.cause.clone()).collect();
    for cause in causes.iter().take(3) {
        // Once more than there are steps, as it starts again.
        for _ in 0..3 {
            let Some(step) = playing.trigger(timeline, cause, now) else {
                break;
            };
            let length = f64::from(step.effects.iter().map(Effect::end).fold(0.0, f32::max));
            watch(&mut out, timeline, &playing, now, length, &times[2..3]);
            now += length * 0.7;
        }
    }
    if count > 1 || !causes.is_empty() {
        let is_back = playing.back(timeline);
        out.push(format!("{is_back} {}", all_poses(timeline, &playing, now)));
    }
    out
}

/// What a slide with this source does.
fn result_of(deck: &mut Deck, part: &str, slide: &str, times: &[f64]) -> Option<Value> {
    deck.package.put_bytes(part, slide.as_bytes().to_vec());
    let motion = deck.motion(part).ok()?;
    Some(json!({
        "timeline": timeline_value(&motion.timeline),
        "poses": play(&motion.timeline, times),
    }))
}

fn merged(fields: &Value, more: &Value) -> Map<String, Value> {
    let mut out = fields.as_object().unwrap().clone();
    out.extend(more.as_object().unwrap().clone());
    out
}

/// The slide after some operations.
fn after(operations: &[Value]) -> (Deck, String) {
    let (mut deck, part) = blank();
    deck.package.put_bytes(&part, slide("").into_bytes());
    let files = Files::from([("sounds/bell.wav".to_owned(), wave())]);
    let done = deck.edit(operations, &files);
    done.unwrap_or_else(|e| panic!("{e}: {operations:?}"));
    (deck, part)
}

#[test]
fn every_effect_is_written_and_played() {
    expect(AREA, "slide.xml", slide(""));
    let all: Vec<Value> = every_effect()
        .iter()
        .map(|own| case(std::slice::from_ref(own), &FEW_TIMES))
        .collect();
    lines("effects.json", &all);
}

/// Each effect with each class and each direction that it has.
fn every_effect() -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for kind in EFFECTS {
        let classes: &[Option<&str>] = if kind.leaves {
            &[None, Some("exit")]
        } else {
            &[None]
        };
        for class in classes {
            for (direction, _) in kind.directions {
                let mut own = json!({ "effect": kind.name });
                if let Some(class) = class {
                    own["kind"] = json!(class);
                }
                if !direction.is_empty() {
                    own["direction"] = json!(direction);
                }
                if kind.needs_color {
                    own["color"] = json!("#CC3300");
                }
                if kind.name == "custom_path" {
                    own["path"] = json!("M 0 0 L 0.1 0.2 C .2 .1 .3 -0.1 0.4 0.05 Z E");
                }
                out.push(own);
            }
        }
    }
    out
}

/// The result of adding these animations to the slide one by one.
fn case(wanted: &[Value], times: &[f64]) -> Value {
    let base = json!({ "op": "add_animation", "slide": 1, "shape": "4" });
    let operations: Vec<Value> = wanted
        .iter()
        .map(|own| Value::Object(merged(&base, own)))
        .collect();
    let (deck, part) = after(&operations);
    let motion = deck.motion(&part).unwrap();
    let told = deck.read_slide(0, ReadOptions::default()).unwrap();
    json!({
        "wanted": wanted,
        "tail": tail(&source(&deck, &part)),
        "poses": play(&motion.timeline, times),
        "told": told["animations"],
    })
}

#[test]
fn options_of_effects_are_written_and_played() {
    let one = |own: Value| case(&[own], &TIMES);
    let all = [
        one(json!({ "effect": "grow_shrink", "size": 150 })),
        one(json!({ "effect": "grow_shrink", "size": 33.3, "bounce_end": 0.5, "duration": 1.5 })),
        one(json!({ "effect": "spin", "degrees": 90, "direction": "counterclockwise" })),
        one(json!({ "effect": "spin", "degrees": 720, "duration": 0.7, "bounce_end": 0.2 })),
        one(json!({ "effect": "transparency", "transparency": 25, "duration": 2 })),
        one(json!({ "effect": "fill_color", "color": "accent2" })),
        one(json!({ "effect": "font_color", "color": "#010203", "duration": 0.25 })),
        one(json!({ "effect": "fade", "delay": 1.25, "duration": 3, "start": "with_previous" })),
        one(json!({ "effect": "fade", "duration": 0 })),
        one(json!({ "effect": "fly", "repeat": 2.5, "direction": "from_top_left" })),
        one(json!({ "effect": "teeter", "repeat": "until_click", "duration": 3.3 })),
        one(json!({ "effect": "pulse", "repeat": "until_end", "delay": 0.1 })),
        one(json!({ "effect": "fly", "text_by": "letter", "text_delay": 20, "bounce_end": 0.1 })),
        one(json!({ "effect": "fade", "text_by": "word" })),
        one(json!({ "effect": "wave", "text_by": "word", "text_delay": 50 })),
        one(json!({ "effect": "zoom", "by_paragraph": true })),
        one(
            json!({ "effect": "wipe", "by_paragraph": true, "start": "after_previous", "delay": 0.5, "text_by": "letter" }),
        ),
        one(
            json!({ "effect": "wipe", "by_paragraph": true, "shape": "7", "sound": "stop_previous" }),
        ),
        one(
            json!({ "effect": "line", "shape": "9", "direction": "right", "duration": 1, "bounce_end": 0.4 }),
        ),
        one(
            json!({ "effect": "custom_path", "path": "m 0 0 l 0.1 0 l 0.1 0.1 z", "duration": 1.234 }),
        ),
        case(
            &[
                json!({ "effect": "fade", "start": "after_previous" }),
                json!({ "effect": "spin", "start": "with_previous", "delay": 0.5, "shape": "7" }),
                json!({ "effect": "grow_shrink", "start": "after_previous", "repeat": 3, "shape": "9" }),
                json!({ "effect": "fly", "kind": "exit", "text_by": "letter" }),
                json!({ "effect": "line", "start": "after_previous", "delay": 0.2 }),
                json!({ "effect": "fade" }),
            ],
            &TIMES,
        ),
        case(
            &[
                json!({ "effect": "fly", "trigger": "7" }),
                json!({ "effect": "fade", "kind": "exit", "trigger": "7", "shape": "9" }),
                json!({ "effect": "spin" }),
                json!({ "effect": "pulse", "trigger": "4", "repeat": "until_end" }),
                json!({ "effect": "fade", "kind": "exit", "trigger": "7", "start": "after_previous" }),
            ],
            &TIMES,
        ),
    ];
    lines("options.json", &all);
}

/// An effect in the main sequence whose settings and inside are given. `TARGET` stands for shape 4.
fn one_effect(node: &str, steps: &str) -> String {
    let steps = steps.replace("TARGET", r#"<p:tgtEl><p:spTgt spid="4"/></p:tgtEl>"#);
    format!(
        r#"<p:timing><p:tnLst><p:par><p:cTn id="1" dur="indefinite" restart="never" nodeType="tmRoot"><p:childTnLst><p:seq concurrent="1" nextAc="seek"><p:cTn id="2" dur="indefinite" nodeType="mainSeq"><p:childTnLst><p:par><p:cTn id="3" fill="hold"><p:stCondLst><p:cond delay="indefinite"/></p:stCondLst><p:childTnLst><p:par><p:cTn id="4" fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst><p:childTnLst><p:par><p:cTn id="5" {node} nodeType="clickEffect"><p:stCondLst><p:cond delay="0"/></p:stCondLst>{steps}</p:cTn></p:par></p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:seq></p:childTnLst></p:cTn></p:par></p:tnLst></p:timing>"#
    )
}

const ENTRANCE: &str = r#"presetID="10" presetClass="entr" presetSubtype="0" fill="hold""#;
const EMPHASIS: &str = r#"presetID="999" presetClass="emph" presetSubtype="0" fill="hold""#;

/// A basic step about one attribute.
fn anim(settings: &str, node: &str, name: &str, more: &str) -> String {
    format!(
        r#"<p:anim {settings}><p:cBhvr additive="base"><p:cTn id="6" {node}/>TARGET<p:attrNameLst><p:attrName>{name}</p:attrName></p:attrNameLst></p:cBhvr>{more}</p:anim>"#
    )
}

fn set(name: &str, value: &str, node: &str) -> String {
    format!(
        r#"<p:set><p:cBhvr><p:cTn id="7" {node}/>TARGET<p:attrNameLst><p:attrName>{name}</p:attrName></p:attrNameLst></p:cBhvr><p:to><p:strVal val="{value}"/></p:to></p:set>"#
    )
}

fn keys(all: &[(&str, &str)]) -> String {
    let all: String = all
        .iter()
        .map(|(at, value)| {
            format!(r#"<p:tav tm="{at}"><p:val><p:strVal val="{value}"/></p:val></p:tav>"#)
        })
        .collect();
    format!("<p:tavLst>{all}</p:tavLst>")
}

fn inside(steps: &str) -> String {
    format!("<p:childTnLst>{steps}</p:childTnLst>")
}

/// Timing that people do not write, but other programs do.
fn odd_timings() -> Vec<String> {
    let fly = anim(
        r#"calcmode="lin" valueType="num""#,
        r#"dur="1000" fill="hold""#,
        "ppt_x",
        &keys(&[
            ("0", "0-#ppt_w/2"),
            ("50000", "#ppt_x+.1"),
            ("100000", "#ppt_x"),
        ]),
    );
    let paced = |settings: &str| {
        let own = anim(
            r#"calcmode="lin" valueType="num""#,
            settings,
            "ppt_y",
            &keys(&[("0", "#ppt_y"), ("100000", "#ppt_y+.3")]),
        );
        one_effect(EMPHASIS, &inside(&own))
    };
    let mut out = vec![
        one_effect(ENTRANCE, &inside(&fly)),
        // Settings of the effect itself.
        one_effect(
            &format!(r#"{ENTRANCE} repeatCount="2500" autoRev="1" accel="30000" decel="50000""#),
            &inside(&fly),
        ),
        one_effect(&format!(r#"{ENTRANCE} repeatDur="2500""#), &inside(&fly)),
        one_effect(
            &format!(r#"{ENTRANCE} repeatCount="indefinite""#),
            &inside(&fly),
        ),
        one_effect(&format!(r#"{ENTRANCE} spd="50000""#), &inside(&fly)),
        one_effect(
            &format!(r#"{ENTRANCE} spd="-100000" dur="400""#),
            &inside(&fly),
        ),
        one_effect(
            r#"presetID="2" presetClass="exit" fill="remove""#,
            &inside(&fly),
        ),
        one_effect(ENTRANCE, ""),
        one_effect("", &inside(&fly)),
        // Settings of a step in it.
        paced(r#"dur="1000" accel="100000" fill="hold""#),
        paced(r#"dur="1000" decel="100000" fill="hold""#),
        paced(r#"dur="1000" accel="80000" decel="80000" fill="hold""#),
        paced(r#"dur="500" autoRev="1" repeatCount="3000" fill="hold""#),
        paced(r#"dur="500" repeatCount="indefinite""#),
        paced(r#"dur="indefinite""#),
        paced(r#"dur="1000" tmFilter="0, 0; .2, .5; .8, .5; 1, 0" fill="hold""#),
        paced(r#"dur="1000" tmFilter="0,0; 0.14,0.36; 0.43,0.73; 0.71,0.91; 1.0,1.0" fill="hold""#),
        paced(r#"dur="1000" tmFilter="0.5; 1,x" fill="hold""#),
        paced(r#"dur="-5""#),
        paced(r#"dur="1e30" fill="hold""#),
        paced(""),
    ];
    // One inside of the other, with waits.
    let wait = |delay: &str, more: &str| {
        format!(
            r#"<p:par><p:cTn id="8" fill="hold"><p:stCondLst><p:cond delay="{delay}"/></p:stCondLst><p:childTnLst>{more}</p:childTnLst></p:cTn></p:par>"#
        )
    };
    out.push(one_effect(
        ENTRANCE,
        &inside(
            &(wait("500", &wait("250", &fly))
                + &wait(
                    "100",
                    &set("style.visibility", "visible", r#"dur="1" fill="hold""#),
                )),
        ),
    ));
    // Values that go from, to and by.
    for (settings, name) in [
        (
            r#"from="0.1" to="0.6" calcmode="lin" valueType="num""#,
            "ppt_x",
        ),
        (r#"by="0.2" calcmode="lin" valueType="num""#, "ppt_y"),
        (
            r#"from="0.5" by="(#ppt_w*2)" calcmode="lin" valueType="num""#,
            "ppt_w",
        ),
        (
            r##"to="#ppt_h*0.5" calcmode="lin" valueType="num""##,
            "ppt_h",
        ),
        (r#"from="10" by="80" calcmode="lin" valueType="num""#, "r"),
        (
            r#"to="0.25" calcmode="discrete" valueType="num""#,
            "style.opacity",
        ),
        (r#"from="-1.0" to="0.5" valueType="num""#, "xshear"),
        (r#"from="0.2" to="-0.5" valueType="num""#, "yshear"),
        (r#"to="1" valueType="num""#, "nothing.known"),
    ] {
        out.push(one_effect(
            EMPHASIS,
            &inside(&anim(settings, r#"dur="1000" fill="hold""#, name, "")),
        ));
    }
    let base = keys(&[
        ("0", "#ppt_x"),
        ("30000", "#ppt_x-0.2"),
        ("100000", "1+#ppt_w/2"),
    ]);
    out.push(one_effect(
        EMPHASIS,
        &inside(&anim(
            r#"calcmode="discrete" valueType="num""#,
            r#"dur="1000" fill="hold""#,
            "ppt_x",
            &base,
        )),
    ));
    let around = r##"<p:tavLst><p:tav tm="0" fmla="#ppt_y-sin(pi*$)/3"><p:val><p:fltVal val="0.5"/></p:val></p:tav><p:tav tm="100000"><p:val><p:fltVal val="1"/></p:val></p:tav></p:tavLst>"##;
    out.push(one_effect(
        EMPHASIS,
        &inside(&anim(
            r#"calcmode="lin" valueType="num""#,
            r#"dur="1000" fill="hold""#,
            "ppt_y",
            around,
        )),
    ));
    out.push(one_effect(EMPHASIS, &inside(&fly.replace("<p:anim ", r#"<p:anim xmlns:p14="http://schemas.microsoft.com/office/powerpoint/2010/main" p14:bounceEnd="40000" "#))));
    // Sizes, turns, movements and colors.
    let behavior = |name: &str, settings: &str, more: &str| {
        let own = format!(
            r#"<p:{name} {settings}><p:cBhvr><p:cTn id="6" dur="1000" fill="hold"/>TARGET<p:attrNameLst><p:attrName>style.color</p:attrName></p:attrNameLst></p:cBhvr>{more}</p:{name}>"#
        );
        one_effect(EMPHASIS, &inside(&own))
    };
    out.extend([
        behavior("animScale", "", r#"<p:by x="150000" y="50000"/>"#),
        behavior("animScale", "", r#"<p:from x="0" y="200000"/><p:to x="100000" y="100000"/>"#),
        behavior("animScale", "", r#"<p:to x="-100000" y="25000"/>"#),
        behavior("animScale", r#"zoomContents="1""#, r#"<p:from x="50%" y="50%"/><p:by x="300%" y="10%"/>"#),
        behavior("animRot", r#"by="21600000""#, ""),
        behavior("animRot", r#"from="5400000" to="-5400000""#, ""),
        behavior("animRot", r#"to="1e99""#, ""),
        behavior("animMotion", r#"origin="layout" path="M 0 0 L 0.25 0.1 E" pathEditMode="relative" rAng="0" ptsTypes="AA""#, r#"<p:rCtr x="1" y="1"/>"#),
        behavior("animMotion", r#"origin="layout""#, r#"<p:by x="25000" y="-50000"/>"#),
        behavior("animMotion", "", r#"<p:from x="10000" y="0"/><p:to x="50000" y="-50000"/>"#),
        behavior("animClr", r#"clrSpc="rgb" dir="cw""#, r#"<p:to><a:srgbClr val="00FF00"/></p:to>"#),
        behavior("animClr", r#"clrSpc="rgb" dir="cw""#, r#"<p:from><a:srgbClr val="FF0000"/></p:from><p:to><a:schemeClr val="accent3"><a:lumMod val="50000"/></a:schemeClr></p:to>"#),
        behavior("animClr", r#"clrSpc="hsl" dir="cw""#, r#"<p:by><p:hsl h="7200000" s="-12549" l="25098"/></p:by>"#),
        behavior("animClr", r#"clrSpc="rgb""#, r#"<p:by><p:rgb r="50000" g="-50000" b="100000"/></p:by>"#),
    ]);
    // The forms of letters.
    let hold = r#"dur="500" fill="hold""#;
    let looks = [
        ("style.fontWeight", "bold"),
        ("style.fontWeight", "normal"),
        ("style.fontStyle", "italic"),
        ("style.textDecorationUnderline", "true"),
        ("style.fontSize", "1.5"),
        ("style.fontSize", "99"),
        ("style.fontFamily", "Comic Sans MS"),
        ("style.opacity", "0.3"),
        ("style.visibility", "hidden"),
        ("fill.type", "solid"),
        ("fill.on", "true"),
        ("style.rotation", "45"),
        ("ppt_x", "0.75"),
    ];
    for (name, value) in looks {
        out.push(one_effect(EMPHASIS, &inside(&set(name, value, hold))));
    }
    let grows = keys(&[("0", "1"), ("100000", "2.5")]);
    out.push(one_effect(
        EMPHASIS,
        &inside(&anim(
            r#"calcmode="lin" valueType="num""#,
            r#"dur="1000" fill="hold""#,
            "style.fontSize",
            &grows,
        )),
    ));
    let flash = keys(&[
        ("0", "normal"),
        ("50000", "bold"),
        ("60000", "normal"),
        ("100000", "normal"),
    ]);
    out.push(one_effect(
        EMPHASIS,
        &inside(&anim(
            r#"calcmode="discrete" valueType="str""#,
            r#"dur="1000" fill="hold""#,
            "style.fontWeight",
            &flash,
        )),
    ));
    // Words and letters.
    let fade = set("style.visibility", "visible", r#"dur="1" fill="hold""#)
        + r#"<p:animEffect transition="in" filter="fade"><p:cBhvr><p:cTn id="7" dur="500"/>TARGET</p:cBhvr></p:animEffect>"#;
    for iterate in [
        r#"<p:iterate type="lt"><p:tmPct val="10000"/></p:iterate>"#,
        r#"<p:iterate type="wd" backwards="1"><p:tmPct val="50%"/></p:iterate>"#,
        r#"<p:iterate type="lt"><p:tmAbs val="75"/></p:iterate>"#,
        r#"<p:iterate type="lt"><p:tmAbs val="99999999999"/></p:iterate>"#,
        r#"<p:iterate type="el"><p:tmPct val="10000"/></p:iterate>"#,
        r#"<p:iterate><p:tmPct val="-10000"/></p:iterate>"#,
    ] {
        out.push(one_effect(ENTRANCE, &(iterate.to_owned() + &inside(&fade))));
    }
    for part in [
        r#"<p:txEl><p:charRg st="4" end="13"/></p:txEl>"#,
        r#"<p:txEl><p:charRg st="21" end="23"/></p:txEl>"#,
        r#"<p:txEl><p:charRg st="13" end="4"/></p:txEl>"#,
        r#"<p:txEl><p:pRg st="1" end="2"/></p:txEl>"#,
        r#"<p:txEl><p:pRg st="5" end="2"/></p:txEl>"#,
        "<p:bg/>",
        "<p:subSp spid=\"7\"/>",
    ] {
        let own = fade.replace(
            "TARGET",
            &format!(r#"<p:tgtEl><p:spTgt spid="4">{part}</p:spTgt></p:tgtEl>"#),
        );
        out.push(one_effect(ENTRANCE, &inside(&own)));
    }
    // What comes after an effect, and commands for videos.
    let after = r#"<p:subTnLst><p:animClr clrSpc="rgb" dir="cw"><p:cBhvr override="childStyle"><p:cTn dur="1" fill="hold" display="0" masterRel="nextClick" afterEffect="1"/>TARGET<p:attrNameLst><p:attrName>ppt_c</p:attrName></p:attrNameLst></p:cBhvr><p:to><a:srgbClr val="808080"/></p:to></p:animClr></p:subTnLst>"#;
    let hides = r#"<p:subTnLst><p:set><p:cBhvr override="childStyle"><p:cTn dur="1" fill="hold" display="0" masterRel="sameClick" afterEffect="1"><p:stCondLst><p:cond evt="end" delay="0"><p:tn val="5"/></p:cond></p:stCondLst></p:cTn>TARGET<p:attrNameLst><p:attrName>style.visibility</p:attrName></p:attrNameLst></p:cBhvr><p:to><p:strVal val="hidden"/></p:to></p:set></p:subTnLst>"#;
    out.push(one_effect(ENTRANCE, &(inside(&fade) + after)));
    out.push(one_effect(ENTRANCE, &(inside(&fade) + hides)));
    for command in [
        "playFrom(1.5)",
        "playFrom(x)",
        "play",
        "togglePause",
        "pause",
        "resume",
        "stop",
        "explode",
    ] {
        let own = format!(
            r#"<p:cmd type="call" cmd="{command}"><p:cBhvr><p:cTn id="6" dur="2000" fill="hold"/>TARGET</p:cBhvr></p:cmd>"#
        );
        out.push(one_effect(
            r#"presetID="1" presetClass="mediacall" fill="hold""#,
            &inside(&own),
        ));
    }
    out
}

#[test]
fn odd_timing_is_read_and_played() {
    let (mut deck, part) = blank();
    let frame = one_effect("@", "@");
    let (head, rest) = frame.split_once('@').unwrap();
    let (_, end) = rest.split_once('@').unwrap();
    let mut all = Vec::new();
    for timing in odd_timings() {
        let mut own = result_of(&mut deck, &part, &slide(&timing), &TIMES).unwrap();
        let inside = timing.strip_prefix(head).unwrap();
        own["source"] = json!(inside.strip_suffix(end).unwrap());
        all.push(own);
    }
    expect(AREA, "timing_frame.txt", format!("{head}@{end}"));
    lines("timings.json", &all);
}

#[test]
fn filters_uncover_the_same() {
    let (mut deck, part) = blank();
    let names = [
        "fade",
        "wipe(left)",
        "wipe(right)",
        "wipe(up)",
        "wipe(down)",
        "wipe",
        "barn(inVertical)",
        "barn(outVertical)",
        "barn(inHorizontal)",
        "barn(outHorizontal)",
        "box(in)",
        "box(out)",
        "circle(in)",
        "circle(out)",
        "diamond(in)",
        "diamond(out)",
        "plus(in)",
        "plus(out)",
        "wheel(1)",
        "wheel(2)",
        "wheel(3)",
        "wheel(4)",
        "wheel(8)",
        "wheel(200)",
        "wheelReverse(1)",
        "wheelReverse(3)",
        "wedge",
        "blinds(horizontal)",
        "blinds(vertical)",
        "checkerboard(across)",
        "checkerboard(down)",
        "randombar(horizontal)",
        "randombar(vertical)",
        "dissolve",
        "pixelate",
        "strips(downLeft)",
        "strips(downRight)",
        "strips(upLeft)",
        "strips(upRight)",
        "slide(fromTop)",
        "slide(fromBottom)",
        "slide(fromLeft)",
        "slide(fromRight)",
        "stretch(across)",
        "stretch(fromLeft)",
        "stretch(fromTop)",
        "stretch(right)",
        "image",
        "wipe(",
        " Wipe ( UP ) ; fade",
        "",
    ];
    let mut all = Vec::new();
    for name in names {
        for way in ["in", "out"] {
            let steps = format!(
                r#"<p:animEffect transition="{way}" filter="{name}"><p:cBhvr><p:cTn id="6" dur="1000" fill="hold"/>TARGET</p:cBhvr></p:animEffect>"#
            );
            let source = slide(&one_effect(EMPHASIS, &inside(&steps)));
            let own = result_of(
                &mut deck,
                &part,
                &source,
                &[0.0, 0.1, 0.37, 0.5, 0.86, 1.01],
            )
            .unwrap();
            all.push(json!({ "filter": name, "way": way, "poses": own["poses"] }));
        }
    }
    lines("filters.json", &all);
}

/// The same random numbers as in the Blood tests, each below what is asked for.
fn dice(mut seed: u64) -> impl FnMut(usize) -> usize {
    move |below| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % below
    }
}

fn random_formula(next: &mut impl FnMut(usize) -> usize, depth: usize) -> String {
    const WORDS: [&str; 12] = [
        "#ppt_x", "#ppt_y", "ppt_w", "#ppt_h", "ppt_x", "$", "pi", "e", "0.5", "2", "1.5e-1", ".25",
    ];
    const NAMES: [&str; 14] = [
        "sin", "cos", "abs", "sqrt", "exp", "ln", "min", "max", "floor", "ceil", "atan", "tan",
        "rand", "asin",
    ];
    if depth == 0 || next(4) == 0 {
        return WORDS[next(WORDS.len())].to_owned();
    }
    let one = random_formula(next, depth - 1);
    match next(5) {
        0 => format!("({one})"),
        1 => format!("-{one}"),
        2 => {
            let name = NAMES[next(NAMES.len())];
            if matches!(name, "min" | "max") {
                format!("{name}({one}, {})", random_formula(next, depth - 1))
            } else {
                format!("{name}({one})")
            }
        }
        _ => format!(
            "{one}{}{}",
            ["+", "-", "*", "/", "^", "%"][next(6)],
            random_formula(next, depth - 1)
        ),
    }
}

#[test]
fn formulas_and_paths_have_the_same_values() {
    let (mut deck, part) = blank();
    let mut next = dice(17);
    let mut formulas: Vec<String> = [
        "1+#ppt_h/2",
        "0-#ppt_w/2",
        "#ppt_x-.5",
        "#ppt_y+0.31",
        "#ppt_x+(cos(-2*pi*(1-$))*-#ppt_x)*(1-$)",
        "-2^2",
        "2^-1^2",
        "2*(3+4)%5",
        "1/0",
        "sqrt(0-1)",
        "ln(0)",
        "1e39",
        "1e-50",
        "1..2",
        "((((1))))",
        "max(1)",
        "min(1,2,3)",
        "sin()",
        "foo(1)",
        "#ppt_z",
        "1 2",
        "",
        " ",
        "(",
        "#PPT_X",
        "style.rotation",
        "5%0",
        "-5%3",
        "exp(1000)",
        "ppt_r+1",
        "#style.opacity",
        "--1",
        "+1",
        "1*-2",
        "2^0.5^2",
        "1,5",
    ]
    .map(str::to_owned)
    .to_vec();
    for _ in 0..160 {
        let mut own = random_formula(&mut next, 4);
        if next(6) == 0 {
            own.truncate(next(own.len()));
        }
        formulas.push(own);
    }
    let properties = [
        "ppt_x",
        "ppt_y",
        "ppt_w",
        "ppt_h",
        "r",
        "style.opacity",
        "xshear",
    ];
    let mut all = Vec::new();
    for (i, formula) in formulas.iter().enumerate() {
        let property = properties[i % properties.len()];
        let own = if i % 3 == 0 {
            format!(
                r#"<p:tavLst><p:tav tm="0" fmla="{formula}"><p:val><p:fltVal val="0"/></p:val></p:tav><p:tav tm="100000"><p:val><p:fltVal val="1"/></p:val></p:tav></p:tavLst>"#
            )
        } else {
            keys(&[("0", "0.5"), ("60000", formula), ("100000", "#ppt_x")])
        };
        let steps = anim(
            r#"calcmode="lin" valueType="num""#,
            r#"dur="1000" fill="hold""#,
            property,
            &own,
        );
        let source = one_effect(EMPHASIS, &inside(&steps));
        let own = result_of(&mut deck, &part, &slide(&source), &[0.2, 0.6, 0.9]).unwrap();
        all.push(json!({ "formula": formula, "poses": own["poses"] }));
    }
    lines("formulas.json", &all);

    let paths = [
        "M 0 0 L 0.25 0.1 E",
        "M 0 0 L 0.1 0 L 0.1 0.2 L 0 0.2 Z",
        "m 0 0 l 0.1 0 l 0 0.1 z",
        "M0,0L.5.5",
        "M 0 0 C 0.1 0.2 0.3 0.4 0.5 0 E",
        "M 0 0 c .1 0 .2 .1 .2 .2 c 0 .1 -.1 .2 -.2 .2",
        "M 0 0 H 0.5 V 0.5 H 0",
        "M 0.1 0.1 L 0.2 0.2",
        "M 0 0",
        "",
        "L 0.1 0.1",
        "M 0 0 L 0 0 L 0 0",
        "M 0 0 L 1",
        "M 0 0 X 1 2",
        "M 0 0 L 1e9 1e9",
        "M 0 0 L 0.1 0.1 E L 5 5",
        "M 0 0 L 0.1 0.2 M 0.5 0.5 L 0.6 0.6",
        "M -1.2E-3 3e-2 L 1 1",
        "M 0 0 L (#ppt_x) 1",
        "M 0 0 Q 0.1 0.1 0.2 0",
        "M 0 0 0.1 0.1 0.2 0",
        "M 0 0 L 0.1 0.1 Z L 0.3 0",
    ];
    let mut all = Vec::new();
    for path in paths {
        let steps = format!(
            r#"<p:animMotion origin="layout" path="{path}" pathEditMode="relative"><p:cBhvr><p:cTn id="6" dur="1000" fill="hold"/>TARGET</p:cBhvr></p:animMotion>"#
        );
        let timing = one_effect(EMPHASIS, &inside(&steps));
        let own = result_of(
            &mut deck,
            &part,
            &slide(&timing),
            &[0.0, 0.15, 0.4, 0.5, 0.75, 1.01],
        )
        .unwrap();
        // How an edit writes it, or nothing when it is refused.
        let (mut other, name) = after(&[]);
        let wanted = json!({ "op": "add_animation", "slide": 1, "shape": "4", "effect": "custom_path", "path": path });
        let written = other.edit(&[wanted], &Files::new()).ok().and_then(|_| {
            let made = source(&other, &name);
            let (_, rest) = made.split_once(" path=\"")?;
            Some(rest.split_once('"')?.0.to_owned())
        });
        all.push(json!({ "path": path, "poses": own["poses"], "written": written }));
    }
    lines("paths.json", &all);
}

/// XML with other values between some of its quotes, as in the Blood tests.
fn damaged(good: &str, most: usize, next: &mut impl FnMut(usize) -> usize) -> String {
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
    for _ in 0..next(most) {
        let at = next(parts.len() / 2) * 2 + 1;
        if at < parts.len() && !parts[at - 1].contains("xmlns") {
            parts[at] = WORDS[next(WORDS.len())].to_owned();
        }
    }
    parts.join("\"")
}

#[test]
fn damaged_timing_does_the_same() {
    let (mut deck, part) = blank();
    let mut next = dice(23);
    let mut goods = odd_timings();
    for own in every_effect() {
        let own = case(&[own], &TIMES);
        goods.push(own["tail"].as_str().unwrap().to_owned());
    }
    let mut all = Vec::new();
    for i in 0..260 {
        let from = next(goods.len());
        let bad = damaged(&goods[from], 7, &mut next);
        let made = result_of(&mut deck, &part, &slide(&bad), &[0.3, 1.01]);
        all.push(json!({ "number": i, "from": from, "result": made }));
    }
    lines("damaged.json", &all);
}

fn filter_text(filter: Filter) -> String {
    let way = |inward: bool| if inward { "in" } else { "out" };
    let lie = |upright: bool| if upright { "vertical" } else { "horizontal" };
    match filter {
        Filter::Fade => "fade".into(),
        Filter::Wipe(edge) => format!("wipe {}", edge_text(edge)),
        Filter::Barn { upright, inward } => format!("barn {} {}", lie(upright), way(inward)),
        Filter::Box { inward } => format!("box {}", way(inward)),
        Filter::Circle { inward } => format!("circle {}", way(inward)),
        Filter::Diamond { inward } => format!("diamond {}", way(inward)),
        Filter::Plus { inward } => format!("plus {}", way(inward)),
        Filter::Wheel(spokes) => format!("wheel {spokes}"),
        Filter::WheelReverse(spokes) => format!("wheel back {spokes}"),
        Filter::Wedge => "wedge".into(),
        Filter::Blinds { upright } => format!("blinds {}", lie(upright)),
        Filter::Checkerboard { down } => format!("checkerboard {down}"),
        Filter::RandomBars { upright } => format!("bars {}", lie(upright)),
        Filter::Dissolve => "dissolve".into(),
        Filter::Strips { right, bottom } => format!("strips {right} {bottom}"),
        Filter::Slide(edge) => format!("slide {}", edge_text(edge)),
        Filter::Stretch(edge) => format!("stretch {}", edge.map_or("across", edge_text)),
    }
}

fn kind_text(kind: TransitionKind) -> String {
    match kind {
        TransitionKind::Cut { through_black } => format!("cut {through_black}"),
        TransitionKind::Fade { through_black } => format!("fade {through_black}"),
        TransitionKind::Mask(filter) => format!("mask {}", filter_text(filter)),
        TransitionKind::Push(edge) => format!("push {}", edge_text(edge)),
        TransitionKind::Cover((x, y)) => format!("cover {x} {y}"),
        TransitionKind::Uncover((x, y)) => format!("uncover {x} {y}"),
        TransitionKind::Reveal {
            from,
            through_black,
        } => format!("reveal {} {through_black}", edge_text(from)),
        TransitionKind::Zoom { inward } => format!("zoom {inward}"),
        TransitionKind::Shade(own) => {
            let moves = own.kind.moves_content();
            format!(
                "shade {:?} {} {} {} {moves}",
                own.kind, own.way.0, own.way.1, own.form
            )
        }
        TransitionKind::Morph(by) => format!("morph {by:?}"),
        TransitionKind::Random => "random".into(),
    }
}

fn transition_value(own: Option<&Transition>) -> Value {
    let Some(own) = own else { return Value::Null };
    json!([
        own.kind.map(kind_text),
        own.name,
        own.direction,
        short(own.duration),
        own.on_click,
        own.after.map(short),
        sound_value(own.sound.as_ref()),
    ])
}

#[test]
fn transitions_are_written_and_read() {
    let mut wanted: Vec<Vec<Value>> = Vec::new();
    let mut names = Vec::new();
    for own in transitions() {
        names.push(json!([
            own.name,
            own.label,
            own.directions,
            format!("{:?}", own.group)
        ]));
        wanted.push(vec![json!({ "type": own.name })]);
        for direction in own.directions {
            wanted.push(vec![
                json!({ "type": own.name, "direction": direction, "duration": 1.25 }),
            ]);
        }
    }
    lines("transition_names.json", &names);
    wanted.extend([
        vec![json!({ "type": "fade", "duration": 0.3, "advance_after_seconds": 2.5, "advance_on_click": false })],
        vec![json!({ "advance_after_seconds": 0 })],
        vec![json!({ "advance_on_click": false })],
        vec![json!({ "sound": "stop_previous" })],
        vec![json!({ "type": "push", "sound": "sounds/bell.wav", "loop_sound": true })],
        vec![json!({ "type": "push", "sound": "sounds/bell.wav" }), json!({ "duration": 3 })],
        vec![json!({ "type": "push", "sound": "sounds/bell.wav" }), json!({ "sound": "none", "advance_after_seconds": 1 })],
        vec![json!({ "type": "vortex", "advance_after_seconds": 1 }), json!({ "advance_by_itself": false, "duration": 10 })],
        vec![json!({ "type": "morph" }), json!({ "advance_on_click": false })],
        vec![json!({ "type": "wheel", "duration": 0.9 }), json!({ "type": "none" })],
        vec![json!({ "type": "wheel", "advance_after_seconds": 5 }), json!({ "type": "none" })],
    ]);
    let mut all = Vec::new();
    for steps in &wanted {
        let base = json!({ "op": "set_transition", "slide": 1 });
        let own: Vec<Value> = steps
            .iter()
            .map(|own| Value::Object(merged(&base, own)))
            .collect();
        let (deck, part) = after(&own);
        let motion = deck.motion(&part).unwrap();
        let told = deck.read_slide(0, ReadOptions::default()).unwrap();
        all.push(json!({
            "wanted": steps,
            "tail": tail(&source(&deck, &part)),
            "read": transition_value(motion.transition.as_ref()),
            "told": told["transition"],
        }));
    }
    lines("transitions.json", &all);

    let mut next = dice(29);
    let (mut deck, part) = blank();
    let mut bad = Vec::new();
    for i in 0..400 {
        let from = next(all.len());
        let good = all[from]["tail"].as_str().unwrap();
        // Without a transition nothing can be damaged.
        if good.is_empty() {
            continue;
        }
        let own = damaged(good, 6, &mut next);
        deck.package.put_bytes(&part, slide(&own).into_bytes());
        let read = deck
            .motion(&part)
            .ok()
            .map(|m| transition_value(m.transition.as_ref()));
        bad.push(json!([i, from, read.is_some(), read]));
    }
    lines("damaged_transitions.json", &bad);

    let seeds = [0u64, 1, 2, 3, 17, 40, 99, 1234, 56_789, 1 << 40, u64::MAX];
    let settled = seeds.map(|seed| {
        json!([
            seed.to_string(),
            kind_text(TransitionKind::Random.settled(seed))
        ])
    });
    lines("settled.json", &settled);
}

/// A file that a slide links to.
fn wave() -> Vec<u8> {
    let mut out = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
    for number in [16u32, 65_537, 8_000, 16_000, 1_048_578] {
        out.extend(number.to_le_bytes());
    }
    out.extend(b"data");
    out.extend(800u32.to_le_bytes());
    out.resize(out.len() + 800, 0);
    out
}

fn part_of(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = (body.len() as u32 + 8).to_be_bytes().to_vec();
    out.extend(name);
    out.extend(body);
    out
}

/// The head of a film of 20 seconds.
fn movie(brand: &[u8; 4], handler: &[u8; 4], is_turned: bool) -> Vec<u8> {
    let mut head = vec![0; 12];
    head.extend(600u32.to_be_bytes());
    head.extend(12_000u32.to_be_bytes());
    head.resize(100, 0);
    let mut track = vec![0; 84];
    if !is_turned {
        track[40..44].copy_from_slice(&65_536u32.to_be_bytes());
    }
    track[76..80].copy_from_slice(&(640u32 << 16).to_be_bytes());
    track[80..84].copy_from_slice(&(360u32 << 16).to_be_bytes());
    let mut kind = vec![0; 8];
    kind.extend(handler);
    kind.resize(24, 0);
    let media = part_of(b"mdia", &part_of(b"hdlr", &kind));
    let track = part_of(b"trak", &[part_of(b"tkhd", &track), media].concat());
    let mut own = brand.to_vec();
    own.extend([0; 4]);
    let whole = [part_of(b"mvhd", &head), track].concat();
    [
        part_of(b"ftyp", &own),
        part_of(b"moov", &whole),
        part_of(b"mdat", &[1; 50]),
    ]
    .concat()
}

fn media_value(deck: &Deck, part: &str) -> Value {
    let motion = deck.motion(part).unwrap();
    let all = motion.media.iter().map(|m| {
        let marks: Vec<Value> = m
            .bookmarks
            .iter()
            .map(|b| json!([b.name, short(b.at)]))
            .collect();
        let tracks: Vec<Value> = m
            .captions
            .iter()
            .map(|c| json!([c.label, c.language, file_text(&c.file)]))
            .collect();
        json!([
            m.shape,
            m.is_video,
            file_text(&m.file),
            m.start.name(),
            short(m.volume),
            m.is_muted,
            m.loops,
            m.hides_when_stopped,
            m.full_screen,
            m.rewinds,
            m.slides,
            [short(m.trim.0), short(m.trim.1)],
            [short(m.fade.0), short(m.fade.1)],
            marks,
            tracks,
            m.captions_on_slide,
        ])
    });
    all.collect()
}

#[test]
fn media_are_written_and_read() {
    let words = b"WEBVTT\n\n00:01.000 --> 00:02.000\nHello\n".to_vec();
    let files = Files::from([
        ("film.mp4".to_owned(), movie(b"isom", b"vide", false)),
        ("bell.wav".to_owned(), wave()),
        ("en.vtt".to_owned(), words),
    ]);
    let (mut deck, part) = blank();
    deck.package.put_bytes(&part, slide("").into_bytes());
    let add = |more: Value| Value::Object(merged(&json!({ "op": "add_media", "slide": 1 }), &more));
    let done = deck
        .edit(
            &[
                add(json!({ "path": "film.mp4", "start": "automatic", "trim_start": 1.5 })),
                add(json!({ "path": "bell.wav" })),
                add(json!({ "link": "clips/talk.mp4", "fade_out": 1, "start": "in_sequence" })),
                json!({ "op": "add_animation", "slide": 1, "shape": "4", "effect": "fade" }),
            ],
            &files,
        )
        .unwrap();
    let ids: Vec<&str> = done[..3]
        .iter()
        .map(|own| own["shape"].as_str().unwrap())
        .collect();
    expect(AREA, "media.pptx", deck.save().unwrap());
    let mut all =
        vec![json!({ "tail": tail(&source(&deck, &part)), "media": media_value(&deck, &part) })];
    for (shape, more) in [
        (
            0,
            json!({ "volume": 35, "muted": true, "loop": true, "full_screen": true, "rewind": true, "hide_when_stopped": true, "across_slides": true }),
        ),
        (
            0,
            json!({ "volume": 100, "muted": false, "loop": false, "full_screen": false, "rewind": false, "hide_when_stopped": false, "across_slides": false }),
        ),
        (0, json!({ "start": "on_click" })),
        (0, json!({ "start": "in_sequence", "trim_end": 2.25 })),
        (
            0,
            json!({ "start": "automatic", "trim_start": 0, "trim_end": 3, "fade_in": 0.5 }),
        ),
        (
            0,
            json!({ "bookmarks": [{ "name": "B \"x\"", "time": 4 }, { "name": "A", "time": 1.5 }] }),
        ),
        (0, json!({ "bookmarks": [], "fade_in": 0, "fade_out": 2 })),
        (1, json!({ "start": "automatic", "volume": 12.5 })),
        (
            1,
            json!({ "loop": true, "across_slides": true, "start": "in_sequence" }),
        ),
        (
            2,
            json!({ "start": "automatic", "trim_start": 1, "fade_out": 0 }),
        ),
        (
            2,
            json!({ "bookmarks": [{ "name": "Mark", "time": 0.25 }] }),
        ),
    ] {
        let own = merged(
            &json!({ "op": "set_media", "slide": 1, "shape": ids[shape] }),
            &more,
        );
        deck.edit(&[Value::Object(own)], &files).unwrap();
        let made = source(&deck, &part);
        all.push(json!({
            "shape": ids[shape], "set": more, "slide": made.split_once("</p:cxnSp>").unwrap().1, "media": media_value(&deck, &part),
            "told": deck.read_slide(0, ReadOptions::default()).unwrap()["media"],
        }));
    }
    lines("media.json", &all);

    let own = json!({ "op": "set_media", "slide": 1, "shape": ids[0], "captions": "en.vtt", "captions_label": "English", "captions_language": "en" });
    let bell = json!({ "op": "set_transition", "slide": 1, "type": "fade", "sound": "bell.wav" });
    let marks = json!({ "op": "set_media", "slide": 1, "shape": ids[0], "bookmarks": [{ "name": "Go", "time": 2 }] });
    let starts = json!({ "op": "add_animation", "slide": 1, "shape": "7", "effect": "fly", "trigger": ids[0], "bookmark": "Go", "sound": "bell.wav" });
    deck.edit(&[own, bell, marks, starts], &files).unwrap();
    expect(AREA, "captions.pptx", deck.save().unwrap());
    let motion = deck.motion(&part).unwrap();
    let told = deck.read_slide(0, ReadOptions::default()).unwrap();
    let told = ["transition", "animations", "media"].map(|name| told[name].clone());
    lines(
        "captions_deck.json",
        &[
            media_value(&deck, &part),
            timeline_value(&motion.timeline),
            transition_value(motion.transition.as_ref()),
            json!(play(&motion.timeline, &TIMES)),
            json!(told),
        ],
    );
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn captions_and_heads_are_read() {
    let good = "\u{feff}WEBVTT - talk\n\nNOTE a note\n--\n\n1\n00:01.000 --> 00:02.500 line:0\n<v Ann>Hello &amp; <i>welcome</i>\nto &lt;Rust&gt; &nbsp;é&quot;\n\n01:00:00.000 --> 01:00:01.000\r\nLate\r\n\n00:05.000 --> 00:04.000\nWrong\n\nx --> y\nWrong\n\n00:00.5 --> 1:00\t<b>\n a < b > c\n\n25:00:00.0-->26:00:00.0\nToo late\n";
    let told = |bytes: &[u8]| -> Value {
        let all = captions(bytes);
        all.iter()
            .map(|c| json!([short(c.from), short(c.to), c.text]))
            .collect()
    };
    let mut next = dice(31);
    let mut all = vec![json!([good, told(good.as_bytes())])];
    // Letters of one byte in the place of others, so that it stays text.
    let ascii = good.replace(['\u{feff}', 'é'], "");
    for _ in 0..200 {
        let mut bytes = ascii.clone().into_bytes();
        for _ in 0..1 + next(8) {
            let at = next(bytes.len());
            bytes[at] = b"<>&:-.\n 0;"[next(10)];
        }
        all.push(told(&bytes));
    }
    lines("captions.json", &all);

    let mut mp3 = vec![0xff, 0xfb, 0x90, 0x00];
    mp3.resize(600, 0);
    let mut tagged = b"ID3\x04\0\0\0\0\0\x05tag..".to_vec();
    tagged.extend(&mp3);
    let mut counted = mp3.clone();
    counted[36..40].copy_from_slice(b"Xing");
    counted[43] = 1;
    counted[46..48].copy_from_slice(&[4, 1]);
    let mut long = part_of(b"ftyp", b"M4A \0\0\0\0");
    let mut head = vec![1, 0, 0, 0];
    head.resize(20, 0);
    head.extend(1000u32.to_be_bytes());
    head.extend(90_500u64.to_be_bytes());
    long.extend(part_of(b"moov", &part_of(b"mvhd", &head)));
    let goods: Vec<Vec<u8>> = vec![
        movie(b"isom", b"vide", false),
        movie(b"qt  ", b"vide", true),
        movie(b"isom", b"soun", false),
        movie(b"M4V ", b"vide", false),
        long,
        wave()[..444].to_vec(),
        mp3,
        tagged,
        counted,
        b"RIFF\0\0\0\0AVI LIST".to_vec(),
        b"FORM\0\0\0\0AIFFCOMM".to_vec(),
        vec![0x30, 0x26, 0xb2, 0x75, 0, 0, 0, 0, 0, 0, 0, 0],
        vec![0x1a, 0x45, 0xdf, 0xa3, 0, 0, 0, 0, 0, 0, 0, 0],
        vec![0xff, 0xf1, 0x50, 0x80, 0, 0, 0, 0, 0, 0, 0, 0],
        b"\x89PNG and more bytes".to_vec(),
        part_of(b"wide", &[0; 20]),
    ];
    let told = |bytes: &[u8]| {
        probe(bytes).map(|own| {
            json!([
                own.is_video,
                own.extension,
                own.content_type,
                own.seconds.map(short),
                own.size.map(|(w, h)| [short(w), short(h)])
            ])
        })
    };
    let mut all: Vec<Value> = goods
        .iter()
        .map(|own| json!([hex(own), told(own)]))
        .collect();
    for _ in 0..500 {
        let from = next(goods.len());
        let mut bad = goods[from].clone();
        for _ in 0..1 + next(6) {
            let at = next(bad.len());
            bad[at] = [0, 1, 0xff, 8, 0x20][next(5)];
        }
        if next(4) == 0 {
            bad.truncate(next(bad.len() + 1));
        }
        all.push(json!([from, told(&bad)]));
    }
    lines("heads.json", &all);
}

#[test]
fn tints_and_letters_are_the_same() {
    let colors = [
        (255, 0, 0, 255),
        (12, 200, 90, 128),
        (0, 0, 0, 255),
        (255, 255, 255, 255),
        (128, 128, 128, 10),
        (51, 102, 153, 255),
    ];
    let tints = [
        Tint::By(120.0, 0.0, 0.0),
        Tint::By(-45.5, 0.25, -0.1),
        Tint::By(0.0, -0.7, 0.3),
        Tint::By(3600.0, 1.0, -1.0),
        Tint::Add(0.1, -0.2, 0.9),
        Tint::To(Color::rgb(1, 2, 3)),
    ];
    let mut all = Vec::new();
    for tint in tints {
        for (r, g, b, a) in colors {
            let color = Color { r, g, b, a };
            all.push(json!([
                tint_text(tint),
                color_text(color),
                color_text(tint.of(color))
            ]));
        }
    }
    lines("tints.json", &all);

    // The places that the words and letters of drawn text have.
    let mut all = Vec::new();
    for unit in ["letter", "word"] {
        let (deck, part) = after(&[
            json!({ "op": "add_animation", "slide": 1, "shape": "4", "effect": "fade", "text_by": unit }),
        ]);
        let stage = deck.stage(&part, 1, false).unwrap();
        let mut spots = Vec::new();
        for piece in &stage.pieces {
            let Piece::Moves(actor) = piece else { continue };
            for layer in &actor.layers {
                let Some(Part::Paragraphs(n, _)) = layer.part else {
                    continue;
                };
                for (spot, _) in &layer.bits {
                    spots.push(json!([
                        n,
                        spot.letter,
                        spot.word,
                        spot.chars.0,
                        spot.chars.1
                    ]));
                }
            }
        }
        all.push(json!([unit, spots]));
    }
    lines("spots.json", &all);
}

/// Gives a layout or master this timing.
fn animate(deck: &mut Deck, part: &str, timing: &str, builds: &str) {
    let old = source(deck, part);
    let timing = timing.replace(
        "</p:tnLst>",
        &format!("</p:tnLst><p:bldLst>{builds}</p:bldLst>"),
    );
    // The format wants it before the styles of a master, but readers take it anywhere.
    let at = old.rfind("</p:").unwrap();
    let new = format!("{}{timing}{}", &old[..at], &old[at..]);
    deck.package.put_bytes(part, new.into_bytes());
}

/// The ids of the places in a layout: the title and the text.
fn places(source: &str) -> Vec<String> {
    let shapes = source
        .split("<p:sp>")
        .skip(1)
        .filter(|own| own.contains("<p:ph"));
    let ids = shapes.map(|own| {
        let (_, rest) = own.split_once("<p:cNvPr id=\"").unwrap();
        rest.split_once('"').unwrap().0.to_owned()
    });
    ids.take(2).collect()
}

#[test]
fn layouts_move_what_is_on_slides() {
    let spec = json!({ "title": "Motion", "slides": [{ "layout": "content", "title": "Plan", "body": ["One", { "text": "More", "level": 2 }, "Two", { "text": "Deep", "level": 3 }] }] });
    let mut deck = create(spec.as_object().unwrap(), &Files::new()).unwrap().0;
    let (_, core) = (
        0,
        "<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\"/>",
    );
    deck.package.put_bytes("docProps/core.xml", core.into());
    let part = deck.slides().unwrap()[0].part.clone();
    let chain = deck.chain(&part).unwrap();
    let layout = chain.layout.as_ref().unwrap().0.clone();
    let master = chain.master.as_ref().unwrap().0.clone();

    let appear = |id: &str, paragraph: Option<usize>, start: &str, class: &str| {
        let part = paragraph
            .map(|n| format!(r#"<p:txEl><p:pRg st="{n}" end="{n}"/></p:txEl>"#))
            .unwrap_or_default();
        let seen = if class == "exit" { "hidden" } else { "visible" };
        format!(
            r#"<p:par><p:cTn id="0" presetID="1" presetClass="{class}" presetSubtype="0" fill="hold" nodeType="{start}"><p:stCondLst><p:cond delay="250"/></p:stCondLst><p:childTnLst><p:set><p:cBhvr><p:cTn id="0" dur="500" fill="hold"/><p:tgtEl><p:spTgt spid="{id}">{part}</p:spTgt></p:tgtEl><p:attrNameLst><p:attrName>style.visibility</p:attrName></p:attrNameLst></p:cBhvr><p:to><p:strVal val="{seen}"/></p:to></p:set></p:childTnLst></p:cTn></p:par>"#
        )
    };
    let clicks = |all: &[String]| {
        let all: String = all
            .iter()
            .map(|own| {
                let begin = if own.contains("clickEffect") { "indefinite" } else { "0" };
                format!(r#"<p:par><p:cTn id="0" fill="hold"><p:stCondLst><p:cond delay="{begin}"/></p:stCondLst><p:childTnLst><p:par><p:cTn id="0" fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst><p:childTnLst>{own}</p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:par>"#)
            })
            .collect();
        let trigger = r#"<p:seq><p:cTn id="0" nodeType="interactiveSeq"><p:stCondLst><p:cond evt="onClick" delay="0"><p:tgtEl><p:spTgt spid="900"/></p:tgtEl></p:cond></p:stCondLst><p:childTnLst>TRIGGERED</p:childTnLst></p:cTn></p:seq>"#;
        format!(
            r#"<p:timing><p:tnLst><p:par><p:cTn id="1" dur="indefinite" restart="never" nodeType="tmRoot"><p:childTnLst><p:seq concurrent="1" nextAc="seek"><p:cTn id="2" dur="indefinite" nodeType="mainSeq"><p:childTnLst>{all}</p:childTnLst></p:cTn></p:seq>{trigger}</p:childTnLst></p:cTn></p:par></p:tnLst></p:timing>"#
        )
    };
    let own = places(&source(&deck, &layout));
    let steps = [
        appear(&own[0], None, "clickEffect", "entr"),
        appear(&own[1], Some(0), "clickEffect", "entr")
            + &appear(&own[1], Some(1), "withEffect", "entr"),
        appear(&own[1], Some(0), "afterEffect", "exit"),
    ];
    let builds = format!(
        r#"<p:bldP spid="{}" grpId="0" build="p" bldLvl="2"/>"#,
        own[1]
    );
    let timing = clicks(&steps).replace("TRIGGERED", "");
    animate(&mut deck, &layout, &timing, &builds);
    let band = r#"<p:sp><p:nvSpPr><p:cNvPr id="900" name="Band"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="900000" cy="900000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:sp></p:spTree>"#;
    let old = source(&deck, &master).replace("</p:spTree>", band);
    deck.package.put_bytes(&master, old.into_bytes());
    let steps = [
        appear("900", None, "afterEffect", "entr"),
        appear("901", None, "clickEffect", "entr"),
    ];
    let more = format!(
        r#"<p:par><p:cTn id="0"><p:childTnLst><p:par><p:cTn id="0"><p:childTnLst>{}</p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:par>"#,
        appear("900", None, "clickEffect", "exit")
    );
    let timing = clicks(&steps).replace("TRIGGERED", &more);
    animate(&mut deck, &master, &timing, "");
    expect(AREA, "layouts.pptx", deck.save().unwrap());

    let motion = deck.motion(&part).unwrap();
    let mut all = vec![
        timeline_value(&motion.inherited),
        json!(play(&motion.inherited, &TIMES)),
    ];
    all.push(deck.read_slide(0, ReadOptions::default()).unwrap()["animations_from_layout"].clone());
    // A slide that hides what is behind it does not wait for it either.
    let hides = source(&deck, &part).replacen("<p:sld ", "<p:sld showMasterSp=\"0\" ", 1);
    deck.package.put_bytes(&part, hides.into_bytes());
    all.push(timeline_value(&deck.motion(&part).unwrap().inherited));
    lines("layouts.json", &all);
}
