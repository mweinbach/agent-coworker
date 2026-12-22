//! Changes the list of animations in `p:timing`.
//!
//! PowerPoint nests effects by click and by when they follow each other, and works out the waits.
//! An edit takes the effects of a sequence out into a flat list, changes that, and nests them
//! again. Each effect keeps its own XML, so one that this code does not know stays as it is.

use std::collections::HashMap;

use super::form::{close, open, timing_of};
use super::presets::Wish;
use super::read::{delay_of, sequences, trigger_of};
use super::{Cause, Class, Effect, Part, Start, Unit};
use crate::slides::edit::Repeat;
use crate::slides::xml::{Element, Node, snippet};

/// One effect in a flat list.
#[derive(Clone)]
pub(crate) struct Entry {
    pub start: Start,
    /// Seconds of its own delay, and how long it takes after that.
    pub delay: f32,
    pub length: f32,
    pub node: Element,
}

impl Entry {
    /// The number of the shape's list of builds that it belongs to.
    pub fn group(&self) -> Option<u32> {
        self.node.child("cTn")?.attr("grpId")?.parse().ok()
    }

    /// Whether it moves a shape without its text.
    pub fn is_body(&self) -> bool {
        self.node
            .find("spTgt")
            .is_some_and(|t| t.child("bg").is_some())
    }

    pub fn paragraph(&self) -> Option<usize> {
        self.node.find("pRg")?.attr("st")?.parse().ok()
    }

    /// Takes over how another effect repeats and ends.
    pub fn keep_timing(&mut self, old: &Self) {
        let (Some(new), Some(old)) = (self.node.child_mut("cTn"), old.node.child("cTn")) else {
            return;
        };
        for name in ["repeatCount", "repeatDur", "autoRev", "fill"] {
            if let Some(value) = old.attr(name) {
                new.set(name, value);
            }
        }
        for name in ["endCondLst", "iterate", "subTnLst"] {
            if let Some(own) = old.child(name) {
                let before = [
                    "stCondLst",
                    "endCondLst",
                    "endSync",
                    "iterate",
                    "childTnLst",
                ];
                let count = match name {
                    "endCondLst" => 1,
                    "iterate" => 3,
                    _ => before.len(),
                };
                new.insert_after(&before[..count], own.clone());
            }
        }
    }
}

const ODD: &str = "The animations of this slide have an unusual form, so they can be played but not changed. Remove them all to start again.";

/// How a sequence with this trigger is found: the main one has none.
pub(crate) type Sequence<'a> = Option<&'a Cause>;

/// `p:par` with a time node that starts after a delay.
fn group(delay: &str, children: Vec<Element>) -> Element {
    let mut node = Element::new("p:cTn").with(&[("id", "0"), ("fill", "hold")]);
    let conditions = node.push(Element::new("p:stCondLst"));
    conditions.push(Element::new("p:cond").with(&[("delay", delay)]));
    let list = node.push(Element::new("p:childTnLst"));
    list.children = children.into_iter().map(Node::Element).collect();
    let mut out = Element::new("p:par");
    out.push(node);
    out
}

fn ms(seconds: f32) -> String {
    format!("{:.0}", f64::from(seconds) * 1000.0)
}

/// Sets how long a time node waits, and keeps its other conditions.
fn set_delay(node: &mut Element, delay: f32) {
    let list = node.ensure("p:stCondLst", &[]);
    let plain = list
        .elements_mut()
        .find(|c| c.is("cond") && c.attr("evt").is_none());
    match plain {
        Some(cond) => cond.set("delay", ms(delay)),
        None => {
            list.push(Element::new("p:cond").with(&[("delay", &ms(delay))]));
        }
    }
}

/// The single time node of a `p:par`, or `None` for anything else.
fn node_of(par: &Element) -> Option<&Element> {
    par.is("par").then(|| par.child("cTn"))?
}

/// Takes a sequence apart. `effects` are its effects as they were read, in the same order.
pub(crate) fn entries(sequence: &Element, effects: &[&Effect]) -> Result<Vec<Entry>, String> {
    let mut out = Vec::new();
    let below = |node: &Element| -> Vec<Element> {
        let list = node.child("childTnLst").into_iter();
        list.flat_map(Element::elements).cloned().collect()
    };
    for click in below(sequence) {
        for wait in below(node_of(&click).ok_or(ODD)?) {
            for node in below(node_of(&wait).ok_or(ODD)?) {
                let own = node_of(&node).ok_or(ODD)?;
                let effect = effects.get(out.len()).ok_or(ODD)?;
                if own
                    .attr("nodeType")
                    .is_none_or(|kind| !kind.ends_with("Effect"))
                {
                    return Err(ODD.into());
                }
                out.push(Entry {
                    start: effect.start,
                    delay: delay_of(own),
                    length: effect.length(),
                    node: node.clone(),
                });
            }
        }
    }
    if out.len() != effects.len() {
        return Err(ODD.into());
    }
    Ok(out)
}

/// Nests a flat list again: clicks hold groups that start one after the other.
fn nest(entries: Vec<Entry>) -> Vec<Element> {
    struct Click {
        starts_itself: bool,
        groups: Vec<(f32, Vec<Element>)>,
        /// When everything so far is over.
        end: f32,
    }
    let mut clicks: Vec<Click> = Vec::new();
    for mut entry in entries {
        if entry.start == Start::Click || clicks.is_empty() {
            clicks.push(Click {
                starts_itself: entry.start != Start::Click,
                groups: Vec::new(),
                end: 0.0,
            });
        }
        let Some(click) = clicks.last_mut() else {
            continue;
        };
        if entry.start == Start::After || click.groups.is_empty() {
            click.groups.push((click.end, Vec::new()));
        }
        let kind = match entry.start {
            Start::Click => "clickEffect",
            Start::With => "withEffect",
            Start::After => "afterEffect",
        };
        if let Some(node) = entry.node.child_mut("cTn") {
            node.set("nodeType", kind);
            set_delay(node, entry.delay);
        }
        if let Some((begin, group)) = click.groups.last_mut() {
            click.end = click.end.max(*begin + entry.delay + entry.length);
            group.push(entry.node);
        }
    }
    let clicks = clicks.into_iter().enumerate().map(|(i, click)| {
        let groups = click.groups.into_iter();
        let groups = groups.map(|(begin, group_nodes)| group(&ms(begin), group_nodes));
        let mut par = group("indefinite", groups.collect());
        if i == 0
            && click.starts_itself
            && let Some(list) = par.path_mut(&["cTn", "stCondLst"])
        {
            // The number of the sequence is put in when all numbers are known.
            let mut cond = Element::new("p:cond").with(&[("evt", "onBegin"), ("delay", "0")]);
            cond.push(Element::new("p:tn").with(&[("val", "main")]));
            list.push(cond);
        }
        par
    });
    clicks.collect()
}

fn event(kind: &str, name: &str, shape: Option<&str>) -> String {
    let target = match shape {
        Some(shape) => format!(r#"<p:spTgt spid="{}"/>"#, crate::slides::xml::escape(shape)),
        None => "<p:sldTgt/>".to_owned(),
    };
    format!(
        r#"<p:{kind}><p:cond evt="{name}" delay="0"><p:tgtEl>{target}</p:tgtEl></p:cond></p:{kind}>"#
    )
}

/// The moment when a video or sound gets to a bookmark.
fn passing(kind: &str, shape: &str, bookmark: &str) -> String {
    use crate::slides::xml::escape;
    format!(
        r#"<p:{kind}><p:cond evt="onMediaBookmark" delay="0"><p:tgtEl><p14:bmkTgt spid="{}" bmkName="{}"/></p:tgtEl></p:cond></p:{kind}>"#,
        escape(shape),
        escape(bookmark)
    )
}

/// An empty sequence, for the main one or for one that something else starts.
fn new_sequence(trigger: Sequence<'_>) -> Result<Element, String> {
    let source = match trigger {
        None => format!(
            r#"<p:seq concurrent="1" nextAc="seek"><p:cTn id="0" dur="indefinite" nodeType="mainSeq"><p:childTnLst/></p:cTn>{}{}</p:seq>"#,
            event("prevCondLst", "onPrev", None),
            event("nextCondLst", "onNext", None)
        ),
        Some(Cause { shape, bookmark }) => {
            let at = |kind: &str| match bookmark {
                Some(bookmark) => passing(kind, shape, bookmark),
                None => event(kind, "onClick", Some(shape)),
            };
            format!(
                r#"<p:seq concurrent="1" nextAc="seek"><p:cTn id="0" restart="whenNotActive" fill="hold" evtFilter="cancelBubble" nodeType="interactiveSeq">{}<p:endSync evt="end" delay="0"><p:rtn val="all"/></p:endSync><p:childTnLst/></p:cTn>{}</p:seq>"#,
                at("stCondLst"),
                at("nextCondLst")
            )
        }
    };
    snippet(&source)
}

/// The list that holds the sequences and the media, made when it is missing. [`tidy`] has to come
/// after a change.
pub(crate) fn root_list(slide: &mut Element) -> Result<&mut Element, String> {
    if open(slide).is_none() {
        let timing = snippet(
            r#"<p:timing><p:tnLst><p:par><p:cTn id="1" dur="indefinite" restart="never" nodeType="tmRoot"><p:childTnLst/></p:cTn></p:par></p:tnLst></p:timing>"#,
        )?;
        slide
            .children
            .retain(|n| !matches!(n, Node::Text(text) if text.trim().is_empty()));
        // The transition comes before it, also when it is wrapped for older programs.
        let at = slide.children.iter().rposition(|n| {
            matches!(n, Node::Element(e) if matches!(e.local(), "cSld" | "clrMapOvr" | "transition")
                || e.is("AlternateContent") && e.elements().any(|b| b.child("transition").is_some()))
        });
        slide
            .children
            .insert(at.map_or(0, |i| i + 1), Node::Element(timing));
    }
    let timing = slide.child_mut("timing").ok_or(ODD)?;
    timing
        .ensure("p:tnLst", &[])
        .path_mut(&["par", "cTn"])
        .map(|node| {
            node.ensure(
                "p:childTnLst",
                &["stCondLst", "endCondLst", "endSync", "iterate"],
            )
        })
        .ok_or_else(|| ODD.into())
}

fn is_sequence(e: &Element, trigger: Sequence<'_>) -> bool {
    e.is("seq")
        && e.child("cTn")
            .is_some_and(|node| trigger_of(node).as_ref() == trigger)
}

/// The sequence with this trigger as it is now.
pub(crate) fn sequence<'a>(slide: &'a Element, trigger: Sequence<'_>) -> Option<&'a Element> {
    sequences(timing_of(slide)?).find(|node| trigger_of(node).as_ref() == trigger)
}

/// Replaces the effects of a sequence.
pub(crate) fn put_entries(
    slide: &mut Element,
    trigger: Sequence<'_>,
    entries: Vec<Entry>,
) -> Result<(), String> {
    let list = root_list(slide)?;
    let steps = nest(entries);
    let at = list
        .children
        .iter()
        .position(|n| matches!(n, Node::Element(e) if is_sequence(e, trigger)));
    if steps.is_empty() {
        if let Some(at) = at {
            list.children.remove(at);
        }
    } else {
        let at = match at {
            Some(at) => at,
            None => {
                // The main sequence comes first, and media last.
                let after = list
                    .children
                    .iter()
                    .rposition(|n| matches!(n, Node::Element(e) if e.is("seq")));
                let at = if trigger.is_none() {
                    0
                } else {
                    after.map_or(0, |i| i + 1)
                };
                list.children
                    .insert(at, Node::Element(new_sequence(trigger)?));
                at
            }
        };
        let Node::Element(sequence) = &mut list.children[at] else {
            return Err(ODD.into());
        };
        let node = sequence.child_mut("cTn").ok_or(ODD)?;
        let inner = node.ensure(
            "p:childTnLst",
            &["stCondLst", "endCondLst", "endSync", "iterate"],
        );
        inner.children = steps.into_iter().map(Node::Element).collect();
    }
    tidy(slide);
    Ok(())
}

/// Numbers every time node again, renews the list of builds, and takes out timing that is empty.
pub(crate) fn tidy(slide: &mut Element) {
    let Some(timing) = open(slide) else {
        return;
    };
    let is_empty = timing.path(&["tnLst", "par", "cTn"]).is_some_and(|root| {
        root.child("childTnLst")
            .is_none_or(|list| list.elements().next().is_none())
    });
    if is_empty {
        slide.remove("timing");
        return;
    }
    // Shapes that can have text have to be listed with their groups.
    let mut shapes = HashMap::new();
    if let Some(tree) = slide.path(&["cSld", "spTree"]) {
        tree.walk(&mut |e| {
            if e.is("sp")
                && let Some(id) = e.path(&["nvSpPr", "cNvPr"]).and_then(|p| p.attr("id"))
            {
                let look = e.child("spPr");
                let has_body = e.child("style").is_some()
                    || look.is_some_and(|p| {
                        p.elements()
                            .any(|c| c.local().ends_with("Fill") && !c.is("noFill"))
                    });
                shapes.insert(id.to_owned(), has_body);
            }
        });
    }
    let Some(timing) = slide.child_mut("timing") else {
        return;
    };
    let mut next = 0u32;
    let mut numbers = HashMap::new();
    let mut main = None;
    timing.walk_mut(&mut |e| {
        if e.is("cTn") {
            next += 1;
            let old = e.attr("id").unwrap_or_default().to_owned();
            numbers.entry(old).or_insert(next);
            e.set("id", next.to_string());
            if e.attr("nodeType") == Some("mainSeq") {
                main = Some(next);
            }
        }
    });
    // What goes with a new effect starts with that effect, whose number was not known before.
    timing.walk_mut(&mut |e| {
        let Some(own) = e.attr("id").filter(|_| e.is("cTn")).map(str::to_owned) else {
            return;
        };
        if let Some(list) = e.child_mut("subTnLst") {
            list.walk_mut(&mut |e| {
                if e.is("tn") && e.attr("val") == Some("0") {
                    e.set("val", format!("={own}"));
                }
            });
        }
    });
    timing.walk_mut(&mut |e| {
        if e.is("tn")
            && let Some(old) = e.attr("val")
        {
            if let Some(own) = old.strip_prefix('=').map(str::to_owned) {
                e.set("val", own);
                return;
            }
            let new = if old == "main" {
                main
            } else {
                numbers.get(old).copied()
            };
            if let Some(new) = new {
                e.set("val", new.to_string());
            }
        }
    });
    list_builds(timing, &shapes);
    close(slide);
}

/// The entries of `p:bldLst` say how the text of each animated shape is built up.
fn list_builds(timing: &mut Element, shapes: &HashMap<String, bool>) {
    let mut wanted: Vec<(String, String, bool, bool)> = Vec::new();
    timing.walk(&mut |e| {
        let Some(group) = e.attr("grpId").filter(|_| e.is("cTn")) else {
            return;
        };
        let Some(target) = e.find("spTgt") else {
            return;
        };
        let shape = target.attr("spid").unwrap_or_default().to_owned();
        if !shapes.contains_key(&shape) {
            return;
        }
        let is_split = target.child("txEl").is_some();
        let is_body = target.child("bg").is_some();
        let found = wanted
            .iter_mut()
            .find(|(own, n, ..)| *own == shape && n == group);
        match found {
            Some((.., split, body)) => {
                *split |= is_split;
                *body |= is_body;
            }
            None => wanted.push((shape, group.to_owned(), is_split, is_body)),
        }
    });
    let mut old: Vec<Element> = Vec::new();
    if let Some(list) = timing.child("bldLst") {
        old.extend(list.elements().cloned());
    }
    let key = |e: &Element| {
        (
            e.attr("spid").map(str::to_owned),
            e.attr("grpId").map(str::to_owned),
        )
    };
    let mut list = Element::new("p:bldLst");
    for (shape, group, is_split, is_body) in wanted {
        let has_body = shapes[&shape];
        let id = (Some(shape.clone()), Some(group.clone()));
        // An entry that still fits stays, with settings this code does not know.
        let kept = old
            .iter()
            .find(|e| e.is("bldP") && key(e) == id && (e.attr("build") == Some("p")) == is_split);
        if let Some(kept) = kept {
            list.push(kept.clone());
            continue;
        }
        let mut build = Element::new("p:bldP").with(&[("spid", &shape), ("grpId", &group)]);
        if is_split {
            build.set("build", "p");
        }
        if is_body || !is_split && has_body {
            build.set("animBg", "1");
        }
        list.push(build);
    }
    // Charts and diagrams have entries of other kinds.
    for e in old.iter().filter(|e| !e.is("bldP")) {
        list.push(e.clone());
    }
    timing.remove("bldLst");
    if list.elements().next().is_some() {
        timing.insert_after(&["tnLst"], list);
    }
}

/// A new effect with its settings.
pub(crate) fn new_effect(
    wish: &Wish,
    shape: &str,
    part: Part,
    group: Option<u32>,
) -> Result<Element, String> {
    let (preset, subtype) = wish.numbers();
    let class = match wish.class {
        Class::Entrance => "entr",
        Class::Exit => "exit",
        Class::Path => "path",
        _ => "emph",
    };
    let mut node = Element::new("p:cTn").with(&[
        ("id", "0"),
        ("presetID", &preset.to_string()),
        ("presetClass", class),
        ("presetSubtype", &subtype.to_string()),
    ]);
    if wish.class == Class::Path {
        node.set("accel", "50000");
        node.set("decel", "50000");
    }
    node.set("fill", "hold");
    if let Some(group) = group {
        node.set("grpId", group.to_string());
    }
    node.set("nodeType", "clickEffect");
    let list = node.push(Element::new("p:childTnLst"));
    list.children = wish
        .steps(shape, part)?
        .into_iter()
        .map(Node::Element)
        .collect();
    let mut out = Element::new("p:par");
    out.push(node);
    Ok(out)
}

/// Makes the words or letters of a text move one after another, each `share` of the time of one
/// after the one before.
pub(crate) fn set_spread(entry: &mut Entry, spread: Option<(Unit, f32)>) {
    // The shape around the text moves as one.
    let spread = spread.filter(|_| !entry.is_body());
    let Some(node) = entry.node.child_mut("cTn") else {
        return;
    };
    node.remove("iterate");
    if let Some((unit, share)) = spread {
        let mut own = Element::new("p:iterate").with(&[("type", unit.code())]);
        let share = format!("{:.0}", share * 100_000.0);
        own.push(Element::new("p:tmPct").with(&[("val", &share)]));
        node.insert_after(&["stCondLst", "endCondLst", "endSync"], own);
    }
}

/// Makes the movements of an effect swing around their end for a share of their time.
pub(crate) fn set_bounce(entry: &mut Entry, share: f32) {
    let value = (share > 0.0).then(|| format!("{:.0}", share * 100_000.0));
    let put = |e: &mut Element, name: &str| match &value {
        Some(value) => e.set(name, value.clone()),
        None => e.unset(name),
    };
    let Some(node) = entry.node.child_mut("cTn") else {
        return;
    };
    put(node, "p14:presetBounceEnd");
    if let Some(list) = node.child_mut("childTnLst") {
        list.walk_mut(&mut |e| {
            if matches!(e.local(), "anim" | "animMotion" | "animRot" | "animScale") {
                put(e, "p14:bounceEnd");
            }
        });
    }
}

/// Sets how often an effect runs.
pub(crate) fn set_repeat(entry: &mut Entry, repeat: Repeat) {
    let Some(node) = entry.node.child_mut("cTn") else {
        return;
    };
    node.remove("endCondLst");
    match repeat {
        Repeat::Times(1.0) => node.unset("repeatCount"),
        Repeat::Times(n) => node.set("repeatCount", ms(n)),
        Repeat::UntilClick | Repeat::UntilEnd => node.set("repeatCount", "indefinite"),
    }
    if let Repeat::UntilClick = repeat
        && let Ok(end) = snippet(&event("endCondLst", "onNext", None))
    {
        node.insert_after(&["stCondLst"], end);
    }
}

/// A number for a new list of builds of a shape.
pub(crate) fn next_group(slide: &Element, shape: &str) -> u32 {
    let mut next = 0;
    if let Some(timing) = timing_of(slide) {
        timing.walk(&mut |e| {
            if e.is("cTn")
                && let Some(group) = e.attr("grpId").and_then(|g| g.parse::<u32>().ok())
                && e.find("spTgt").and_then(|t| t.attr("spid")) == Some(shape)
            {
                next = next.max(group.saturating_add(1));
            }
        });
    }
    next
}

/// Takes out every animation. Media stays, and still plays on a click.
pub(crate) fn clear(slide: &mut Element) {
    let list = open(slide).and_then(|t| t.path_mut(&["tnLst", "par", "cTn", "childTnLst"]));
    if let Some(list) = list {
        list.children.retain(|n| {
            let Node::Element(e) = n else {
                return true;
            };
            let plays = |e: &Element| {
                let mut found = false;
                e.walk(&mut |e| found |= e.is("cmd"));
                found
            };
            !e.is("seq") || e.child("cTn").is_some_and(|n| trigger_of(n).is_some()) && plays(e)
        });
        tidy(slide);
    }
}

/// Stretches the basic steps of an effect so that one run takes `to` instead of `from` seconds.
pub(crate) fn stretch(effect: &mut Element, from: f32, to: f32) {
    if from <= 0.0 || !(to / from).is_finite() {
        return;
    }
    let k = f64::from(to / from);
    let Some(node) = effect.child_mut("cTn") else {
        return;
    };
    let scale = |e: &mut Element, name: &str| {
        // A step of one thousandth only switches something.
        if let Some(n) = e
            .attr(name)
            .and_then(|n| n.parse::<f64>().ok())
            .filter(|n| *n > 1.0)
        {
            e.set(name, format!("{:.0}", (n * k).max(1.0)));
        }
    };
    scale(node, "dur");
    if let Some(list) = node.child_mut("childTnLst") {
        list.walk_mut(&mut |e| match e.local() {
            "cTn" => scale(e, "dur"),
            "cond" if e.attr("evt").is_none() => scale(e, "delay"),
            _ => {}
        });
    }
}
