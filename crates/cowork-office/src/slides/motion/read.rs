//! Reads `p:timing`.

use super::form::timing_of;
use super::formula::Formula;
use super::mask::Filter;
use super::path::MotionPath;
use super::{
    Act, Cause, Change, Class, Command, Effect, Key, MAX_EFFECTS, MAX_SECONDS, Pace, Paint, Part,
    Property, Sound, Spread, Start, Step, Style, Timeline, Tint, Trigger,
};
use crate::slides::theme::{Scheme, percent};
use crate::slides::xml::Element;

/// Basic steps in one effect, and points in one of them.
const MAX_ACTS: usize = 200;
const MAX_KEYS: usize = 500;

/// Seconds from thousandths, or `None` for "indefinite".
fn seconds(raw: Option<&str>) -> Option<f32> {
    let n: f32 = raw?.trim().parse().ok()?;
    n.is_finite().then(|| (n / 1000.0).clamp(0.0, MAX_SECONDS))
}

fn share(raw: Option<&str>) -> Option<f32> {
    percent(raw?).map(|n| n.clamp(-1_000.0, 1_000.0))
}

/// How long a time node waits after its parent starts.
pub(super) fn delay_of(node: &Element) -> f32 {
    let conditions = node.child("stCondLst").into_iter();
    conditions
        .flat_map(|list| list.named("cond"))
        .filter(|cond| cond.attr("evt").is_none())
        .find_map(|cond| seconds(cond.attr("delay")))
        .unwrap_or(0.0)
}

fn pace_of(node: &Element) -> Pace {
    let duration = seconds(node.attr("dur"));
    let repeat = match node.attr("repeatCount") {
        Some("indefinite") => f32::INFINITY,
        Some(n) => n
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|n| n.is_finite() && *n > 0.0)
            .map_or(1.0, |n| (n / 1000.0).min(100_000.0)),
        None => 1.0,
    };
    let portion = |name: &str| share(node.attr(name)).unwrap_or(0.0).clamp(0.0, 1.0);
    let (up, down) = (portion("accel"), portion("decel"));
    // Together they cannot take longer than the run.
    let over = (up + down).max(1.0);
    // A speed can only be given instead of a length, and stretches it.
    let speed = share(node.attr("spd")).filter(|s| *s > 0.01).unwrap_or(1.0);
    let mut out = Pace {
        duration: duration.unwrap_or(0.0) / speed,
        repeat,
        reverses: node.flag("autoRev").unwrap_or(false),
        speed_up: up / over,
        slow_down: down / over,
    };
    if let Some(all) = seconds(node.attr("repeatDur")).filter(|_| out.cycle() > 0.0) {
        out.repeat = out.repeat.min(all / out.cycle());
    }
    out
}

/// Pairs such as `0, 0; .2, .5; 1, 0`: how far along a change is at shares of its time.
fn bends(raw: Option<&str>) -> Vec<(f32, f32)> {
    let pairs = raw.into_iter().flat_map(|raw| raw.split(';'));
    let mut out: Vec<(f32, f32)> = pairs
        .take(MAX_KEYS)
        .filter_map(|pair| {
            let (at, to) = pair.split_once(',')?;
            let number = |n: &str| n.trim().parse::<f32>().ok().filter(|n| n.is_finite());
            Some((number(at)?.clamp(0.0, 1.0), number(to)?.clamp(0.0, 1.0)))
        })
        .collect();
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

/// PowerPoint 2010's "bounce end", as a share of the time.
fn bounce_of(e: &Element, name: &str) -> f32 {
    share(e.prefixed(name)).unwrap_or(0.0).clamp(0.0, 0.95)
}

/// The shape a step works on, and which part of it.
fn target_of(node: &Element) -> Option<(String, Part)> {
    let target = node.child("tgtEl")?.child("spTgt")?;
    let shape = target.attr("spid")?.to_owned();
    let part = if target.child("bg").is_some() {
        Part::Body
    } else if let Some(text) = target.child("txEl") {
        let range = text.child("pRg").or_else(|| text.child("charRg"))?;
        let number = |name: &str| range.attr(name)?.trim().parse::<usize>().ok();
        let (from, to) = (number("st")?, number("end")?);
        if range.is("charRg") {
            Part::Letters(from.min(to), from.max(to))
        } else {
            Part::Paragraphs(from.min(to), from.max(to).min(from + 20_000))
        }
    } else {
        Part::Whole
    };
    Some((shape, part))
}

pub(super) fn property(name: &str) -> Option<Property> {
    Some(match name {
        "ppt_x" => Property::X,
        "ppt_y" => Property::Y,
        "ppt_w" => Property::Width,
        "ppt_h" => Property::Height,
        "r" | "ppt_r" | "style.rotation" => Property::Turn,
        "style.opacity" => Property::Opacity,
        "xshear" | "ppt_xshear" => Property::Lean,
        "yshear" | "ppt_yshear" => Property::LeanDown,
        _ => return None,
    })
}

fn paint(name: &str) -> Option<Paint> {
    Some(match name {
        "fillcolor" | "fill.color" => Paint::Fill,
        "stroke.color" => Paint::Line,
        "style.color" | "ppt_c" => Paint::Text,
        _ => return None,
    })
}

/// A value of `p:val`, `p:to`, and the like, as a formula.
fn formula(holder: &Element) -> Option<Formula> {
    let value = holder.elements().next()?.attr("val")?;
    Formula::read(value)
}

fn keys(e: &Element) -> Vec<Key> {
    let list = e.child("tavLst").into_iter().flat_map(|l| l.named("tav"));
    let mut out: Vec<Key> = list
        .take(MAX_KEYS)
        .filter_map(|tav| {
            let around = tav.attr("fmla").filter(|f| !f.trim().is_empty());
            Some(Key {
                at: share(tav.attr("tm")).unwrap_or(0.0).clamp(0.0, 1.0),
                value: formula(tav.child("val")?)?,
                around: around.and_then(Formula::read),
            })
        })
        .collect();
    out.sort_by(|a, b| a.at.total_cmp(&b.at));
    if out.is_empty() {
        let number = |name: &str| Formula::read(e.attr(name)?);
        let mut put = |at: f32, value: Option<Formula>| {
            out.extend(value.map(|value| Key {
                at,
                value,
                around: None,
            }));
        };
        put(0.0, number("from"));
        put(1.0, number("to"));
    }
    out
}

fn pair(e: Option<&Element>) -> Option<(f32, f32)> {
    let e = e?;
    Some((share(e.attr("x"))?, share(e.attr("y"))?))
}

/// What one basic step changes. `None` for those that are not drawn.
fn change_of(e: &Element, names: &[String], scheme: &Scheme) -> Vec<Change> {
    let properties = || names.iter().filter_map(|name| property(name));
    match e.local() {
        "set" => {
            let value = e
                .child("to")
                .and_then(|to| to.elements().next()?.attr("val"));
            let Some(value) = value else {
                let paints = names.iter().filter_map(|name| paint(name));
                let color = Tint::read(e, scheme);
                return paints
                    .filter_map(|paint| {
                        Some(Change::Color {
                            paint,
                            to: color?,
                            jumps: true,
                        })
                    })
                    .collect();
            };
            if names.iter().any(|n| n == "style.visibility") {
                return vec![Change::Show(value != "hidden")];
            }
            let styles: Vec<Change> = names
                .iter()
                .filter_map(|name| Style::read(name, value))
                .map(|to| Change::Style { to, jumps: true })
                .collect();
            if !styles.is_empty() {
                return styles;
            }
            let Some(value) = Formula::read(value) else {
                return Vec::new();
            };
            properties()
                .map(|property| Change::Value {
                    property,
                    keys: vec![Key {
                        at: 0.0,
                        value: value.clone(),
                        around: None,
                    }],
                    jumps: true,
                })
                .collect()
        }
        "anim" if e.attr("by").is_some() && e.child("tavLst").is_none() => {
            // From where it is, or from what is given, by so much.
            let by = e.attr("by").unwrap_or_default();
            let keys = |name: &str| -> Option<Vec<Key>> {
                let now = if name.starts_with("ppt_") { name } else { "0" };
                let from = e.attr("from").unwrap_or(now);
                let key = |at: f32, value: Formula| Key {
                    at,
                    value,
                    around: None,
                };
                let end = Formula::read(&format!("({from})+({by})"))?;
                Some(vec![key(0.0, Formula::read(from)?), key(1.0, end)])
            };
            let changes = names.iter().filter_map(|name| {
                Some(Change::Value {
                    property: property(name)?,
                    keys: keys(name)?,
                    jumps: false,
                })
            });
            changes.collect()
        }
        "anim" => {
            // Letters change their form at once, or fade over to it.
            let to = e.attr("to").or_else(|| {
                let last = e.child("tavLst")?.named("tav").next_back()?;
                last.child("val")?.elements().next()?.attr("val")
            });
            let styles = names.iter().filter_map(|name| Style::read(name, to?));
            let styles: Vec<Change> = styles
                .map(|to| Change::Style { to, jumps: false })
                .collect();
            if !styles.is_empty() {
                return styles;
            }
            let keys = keys(e);
            if keys.is_empty() {
                return Vec::new();
            }
            properties()
                .map(|property| Change::Value {
                    property,
                    keys: keys.clone(),
                    jumps: e.attr("calcmode") == Some("discrete"),
                })
                .collect()
        }
        "animEffect" => {
            let filter = e.attr("filter").unwrap_or("fade");
            if filter.trim_start().starts_with("image") {
                let list = e.attr("prLst").unwrap_or_default();
                let opacity = list.split(';').find_map(|p| {
                    let (name, value) = p.split_once(':')?;
                    (name.trim() == "opacity").then(|| value.trim().parse::<f32>().ok())?
                });
                let opacity = opacity.filter(|o| o.is_finite());
                return opacity
                    .map(|o| Change::Opacity(o.clamp(0.0, 1.0)))
                    .into_iter()
                    .collect();
            }
            let opens = match e.attr("transition") {
                Some("none") => return Vec::new(),
                way => way != Some("out"),
            };
            // A filter with another name still uncovers the shape, so it fades.
            let filter = Filter::read(filter).unwrap_or(Filter::Fade);
            vec![Change::Mask { filter, opens }]
        }
        "animScale" => {
            let from = pair(e.child("from"));
            let to = pair(e.child("to")).map(|to| (to, false));
            let by = pair(e.child("by")).map(|by| (by, true));
            to.or(by)
                .map(|(to, is_factor)| Change::Scale {
                    from,
                    to,
                    is_factor,
                })
                .into_iter()
                .collect()
        }
        "animRot" => {
            let angle = |name: &str| Some((e.num(name)? / 60_000.0).clamp(-1e5, 1e5));
            let from = angle("from");
            let by = angle("by").or_else(|| Some(angle("to")? - from.unwrap_or(0.0)));
            by.map(|by| Change::Turn { from, by }).into_iter().collect()
        }
        "animMotion" => {
            let path = e.attr("path").and_then(MotionPath::read).or_else(|| {
                let (x, y) = pair(e.child("by"))?;
                MotionPath::read(&format!("M 0 0 L {x} {y}"))
            });
            path.map(Change::Move).into_iter().collect()
        }
        "animClr" => {
            let color = Tint::read(e, scheme);
            let paints = names.iter().filter_map(|name| paint(name));
            paints
                .filter_map(|paint| {
                    Some(Change::Color {
                        paint,
                        to: color?,
                        jumps: false,
                    })
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

fn command_of(e: &Element) -> Option<Command> {
    let name = e.attr("cmd")?.trim();
    Some(match name.split('(').next()? {
        "play" | "resume" => Command::Resume,
        "playFrom" => {
            let from = name.split('(').nth(1)?.trim_end_matches(')').trim();
            Command::Play {
                from: from
                    .parse()
                    .ok()
                    .filter(|n: &f32| n.is_finite())
                    .unwrap_or(0.0)
                    .max(0.0),
            }
        }
        "togglePause" => Command::Toggle,
        "pause" => Command::Pause,
        "stop" => Command::Stop,
        _ => return None,
    })
}

/// The moments at which letters change their form, for steps that go back and forth.
fn flips(e: &Element, names: &[String]) -> Vec<(f32, Style)> {
    if !e.is("anim") || e.attr("calcmode") != Some("discrete") {
        return Vec::new();
    }
    let keys = e.child("tavLst").into_iter().flat_map(|l| l.named("tav"));
    let keys = keys.take(MAX_KEYS).filter_map(|tav| {
        let at = share(tav.attr("tm"))?.clamp(0.0, 1.0);
        let value = tav.child("val")?.elements().next()?.attr("val")?;
        let style = names.iter().find_map(|name| Style::read(name, value))?;
        Some((at, style))
    });
    keys.collect()
}

struct Reader<'a> {
    scheme: &'a Scheme,
    count: usize,
}

/// The basic steps below an effect, with when they start.
#[derive(Default)]
struct Found {
    acts: Vec<Act>,
    command: Option<Command>,
    target: Option<(String, Part)>,
}

impl Reader<'_> {
    fn acts(&self, list: &Element, wait: f32, found: &mut Found) {
        for e in list.elements() {
            if found.acts.len() >= MAX_ACTS {
                return;
            }
            if matches!(e.local(), "par" | "seq" | "excl") {
                if let Some(node) = e.child("cTn")
                    && let Some(inner) = node.child("childTnLst")
                {
                    self.acts(inner, wait + delay_of(node), found);
                }
                continue;
            }
            let Some(common) = e.child("cBhvr") else {
                continue;
            };
            let Some(node) = common.child("cTn") else {
                continue;
            };
            if let Some(target) = target_of(common) {
                found.target.get_or_insert(target);
            }
            let names: Vec<String> = common
                .child("attrNameLst")
                .into_iter()
                .flat_map(|l| l.named("attrName"))
                .map(|name| name.text().trim().to_owned())
                .collect();
            let begin = wait + delay_of(node);
            let pace = pace_of(node);
            if e.is("cmd") {
                found.command = command_of(e);
            }
            let flips = flips(e, &names);
            if !flips.is_empty() {
                found.acts.extend(flips.into_iter().map(|(at, to)| Act {
                    begin: begin + at * pace.duration,
                    pace: Pace {
                        duration: 0.0,
                        ..pace
                    },
                    bends: Vec::new(),
                    bounce: 0.0,
                    change: Change::Style { to, jumps: true },
                }));
                continue;
            }
            let changes = if e.is("cmd") {
                vec![Change::Wait]
            } else {
                change_of(e, &names, self.scheme)
            };
            let bends = bends(node.attr("tmFilter"));
            found.acts.extend(changes.into_iter().map(|change| Act {
                begin,
                pace,
                bends: bends.clone(),
                bounce: bounce_of(e, "bounceEnd"),
                change,
            }));
        }
    }

    fn effect(&self, node: &Element, wait: f32, start: Start) -> Option<Effect> {
        let list = node.child("childTnLst")?;
        let mut found = Found::default();
        self.acts(list, 0.0, &mut found);
        let (shape, part) = found.target?;
        let mut pace = pace_of(node);
        // A basic step without end makes the whole effect go on.
        for act in &mut found.acts {
            if !act.pace.repeat.is_finite() {
                act.pace.repeat = 1.0;
                pace.repeat = f32::INFINITY;
            }
        }
        let one = |a: &Act| a.begin + a.pace.length();
        let length = found.acts.iter().map(one).fold(0.0, f32::max);
        if pace.duration <= 0.0 {
            pace.duration = length;
        }
        let number = |name: &str| node.attr(name)?.trim().parse::<u32>().ok();
        let shows = |on: bool| {
            let mut changes = found.acts.iter().map(|a| &a.change);
            changes.any(|c| *c == Change::Show(on))
        };
        let class = match node.attr("presetClass") {
            Some("entr") => Class::Entrance,
            Some("exit") => Class::Exit,
            Some("emph") => Class::Emphasis,
            Some("path") => Class::Path,
            Some("mediacall") => Class::Media,
            _ if found.command.is_some() => Class::Media,
            _ if shows(true) => Class::Entrance,
            _ if shows(false) => Class::Exit,
            _ => Class::Emphasis,
        };
        let mut later = Found::default();
        let mut after_waits = false;
        if let Some(after) = node.child("subTnLst") {
            self.acts(after, 0.0, &mut later);
            after.walk(&mut |e| after_waits |= e.attr("masterRel") == Some("nextClick"));
        }
        let until_click = node
            .child("endCondLst")
            .is_some_and(|list| list.named("cond").any(|c| c.attr("evt") == Some("onNext")));
        let delay = delay_of(node);
        Some(Effect {
            shape,
            part,
            class,
            preset: number("presetID"),
            subtype: number("presetSubtype").unwrap_or(0),
            start,
            begin: wait + delay,
            delay,
            spread: Spread::read(node, pace.duration),
            bounce: found.acts.iter().map(|a| a.bounce).fold(0.0, f32::max),
            pace,
            rewinds: node.attr("fill") == Some("remove"),
            until_click,
            command: found.command,
            sound: node.child("subTnLst").and_then(Sound::of_effect),
            acts: found.acts,
            after: later.acts,
            after_waits,
        })
    }

    /// Collects the effects at or below a time node.
    fn collect(&mut self, node: &Element, wait: f32, out: &mut Vec<Effect>) {
        let kind = node.attr("nodeType").unwrap_or_default();
        let start = match kind {
            "withEffect" => Start::With,
            "afterEffect" => Start::After,
            _ => Start::Click,
        };
        let is_effect = node.attr("presetClass").is_some() || kind.ends_with("Effect");
        let list = node.child("childTnLst");
        let has_behavior = || {
            let mut below = list.into_iter().flat_map(Element::elements);
            below.any(|e| e.child("cBhvr").is_some())
        };
        if is_effect || has_behavior() {
            if self.count < MAX_EFFECTS {
                self.count += 1;
                out.extend(self.effect(node, wait, start));
            }
            return;
        }
        let wait = wait + delay_of(node);
        for child in list.into_iter().flat_map(Element::elements) {
            if let Some(inner) = child.child("cTn") {
                self.collect(inner, wait, out);
            }
        }
    }

    fn steps(&mut self, sequence: &Element) -> Vec<Step> {
        let list = sequence.child("childTnLst").into_iter();
        list.flat_map(Element::elements)
            .filter_map(|e| {
                let mut effects = Vec::new();
                self.collect(e.child("cTn")?, 0.0, &mut effects);
                (!effects.is_empty()).then_some(Step { effects })
            })
            .collect()
    }
}

/// Whether a step of the main sequence begins together with the sequence.
fn starts_itself(sequence: &Element) -> bool {
    let first = sequence
        .child("childTnLst")
        .and_then(|list| list.elements().next()?.child("cTn"));
    first
        .and_then(|node| node.child("stCondLst"))
        .is_some_and(|list| {
            list.named("cond").any(|cond| {
                cond.attr("evt") == Some("onBegin")
                    || cond.attr("delay").is_some_and(|d| d != "indefinite")
            })
        })
}

/// The sequences directly below the root of the timing tree.
pub(super) fn sequences(timing: &Element) -> impl Iterator<Item = &Element> {
    let root = timing
        .path(&["tnLst", "par", "cTn", "childTnLst"])
        .into_iter();
    root.flat_map(|list| list.named("seq"))
        .filter_map(|seq| seq.child("cTn"))
}

/// What starts an interactive sequence.
pub(super) fn trigger_of(sequence: &Element) -> Option<Cause> {
    let mut starts = sequence.child("stCondLst")?.named("cond");
    starts.find_map(|cond| {
        let target = cond.child("tgtEl")?;
        if let Some(mark) = target.child("bmkTgt") {
            return Some(Cause {
                shape: mark.attr("spid")?.to_owned(),
                bookmark: Some(mark.attr("bmkName")?.to_owned()),
            });
        }
        let shape = target.child("spTgt")?.attr("spid")?;
        (cond.attr("evt") == Some("onClick")).then(|| Cause::click(shape))
    })
}

impl Timeline {
    pub(crate) fn read(slide: &Element, scheme: &Scheme) -> Self {
        let mut out = Self::default();
        let Some(timing) = timing_of(slide) else {
            return out;
        };
        let mut reader = Reader { scheme, count: 0 };
        for sequence in sequences(timing) {
            let steps = reader.steps(sequence);
            if steps.is_empty() {
                continue;
            }
            if let Some(cause) = trigger_of(sequence) {
                out.triggers.push(Trigger { cause, steps });
            } else if out.steps.is_empty() {
                out.starts_itself = starts_itself(sequence);
                out.steps = steps;
            }
        }
        super::spread::count(&mut out, slide);
        out
    }
}
