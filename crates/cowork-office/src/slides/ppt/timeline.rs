//! Animations as PowerPoint 2002 and later store them: a tree of time steps with almost the same
//! parts as in the new format.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fmt::{Display, Write as _};

use super::motion::Cast;
use super::record::{Record, utf16};
use super::sheet::Role;
use crate::slides::xml::escape;

pub const TIME_NODE: u16 = 0xf144;
const SUB_NODE: u16 = 0xf145;
const NODE_ATOM: u16 = 0xf127;
const CONDITIONS: u16 = 0xf125;
const CONDITION: u16 = 0xf128;
const MODIFIER: u16 = 0xf129;
const BEHAVIOR: u16 = 0xf12a;
const ANIMATE: u16 = 0xf12b;
const COLOR: u16 = 0xf12c;
const EFFECT: u16 = 0xf12d;
const MOTION: u16 = 0xf12e;
const ROTATION: u16 = 0xf12f;
const SCALE: u16 = 0xf130;
const SET: u16 = 0xf131;
const COMMAND: u16 = 0xf132;
/// The first atom of each behavior has the number of its list plus this.
const TO_ATOM: u16 = 9;
const TARGET: u16 = 0xf13c;
const PROPERTIES: u16 = 0xf13d;
const NAMES: u16 = 0xf13e;
const KEY_POINTS: u16 = 0xf13f;
const ITERATE: u16 = 0xf140;
const SEQUENCE: u16 = 0xf141;
const VALUE: u16 = 0xf142;
const KEY_POINT: u16 = 0xf143;
const VISUAL_SHAPE: u16 = 0x2afb;
const VISUAL_PAGE: u16 = 0x2b01;
const BUILDS: u16 = 0x2b02;
const BUILD_ATOM: u16 = 0x2b03;
const TEXT_BUILD: u16 = 0x2b08;
const TEXT_BUILD_ATOM: u16 = 0x2b09;
const BUILD_LEVEL: u16 = 0x2b0a;

/// PowerPoint uses six levels.
const MAX_DEPTH: usize = 16;
const FOREVER: i32 = -1;

/// Kinds of condition lists.
const BEGIN: u16 = 1;
const END: u16 = 2;
const NEXT: u16 = 3;
const PREVIOUS: u16 = 4;
const END_TOGETHER: u16 = 5;

const EVENTS: [&str; 12] = [
    "",
    "onBegin",
    "onEnd",
    "begin",
    "end",
    "onClick",
    "onDblClick",
    "onMouseOver",
    "onMouseOut",
    "onNext",
    "onPrev",
    "onStopAudio",
];
const CLASSES: [&str; 6] = ["entr", "exit", "emph", "path", "verb", "mediacall"];
const ROLES: [&str; 9] = [
    "clickEffect",
    "withEffect",
    "afterEffect",
    "mainSeq",
    "interactiveSeq",
    "clickPar",
    "withGroup",
    "afterGroup",
    "tmRoot",
];

/// A setting with its own type.
enum Value {
    Bool(bool),
    Int(i32),
    Float(f32),
    Text(String),
}

impl Value {
    fn read(record: Record<'_>) -> Option<Self> {
        Some(match record.u8(0)? {
            0 => Self::Bool(record.u8(1)? != 0),
            1 => Self::Int(record.i32(1)?),
            2 => Self::Float(
                record
                    .u32(1)
                    .map(f32::from_bits)
                    .filter(|v| v.is_finite())?,
            ),
            3 => Self::Text(utf16(record.data.get(1..)?)),
            _ => return None,
        })
    }

    fn to_xml(&self) -> String {
        match self {
            Self::Bool(on) => format!(r#"<p:boolVal val="{}"/>"#, u8::from(*on)),
            Self::Int(value) => format!(r#"<p:intVal val="{value}"/>"#),
            Self::Float(value) => format!(r#"<p:fltVal val="{value}"/>"#),
            Self::Text(text) => match text.strip_prefix('#').filter(|c| is_hex_color(c)) {
                Some(color) => {
                    format!(r#"<p:clrVal><a:srgbClr val="{color}"/></p:clrVal>"#)
                }
                None => format!(r#"<p:strVal val="{}"/>"#, escape(text)),
            },
        }
    }
}

fn is_hex_color(text: &str) -> bool {
    text.len() == 6 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// One of the settings in a list, by its number.
struct Settings<'a>(Option<Record<'a>>);

impl Settings<'_> {
    fn get(&self, number: u16) -> Option<Value> {
        Value::read(self.0?.child_of(VALUE, number)?)
    }

    fn int(&self, number: u16) -> Option<i32> {
        match self.get(number)? {
            Value::Int(value) => Some(value),
            _ => None,
        }
    }

    /// One of a list of names that are numbered from `first`.
    fn name(&self, number: u16, names: &[&'static str], first: i32) -> Option<&'static str> {
        let at = usize::try_from(self.int(number)?.checked_sub(first)?).ok()?;
        names.get(at).copied()
    }

    fn is_on(&self, number: u16) -> Option<bool> {
        match self.get(number)? {
            Value::Bool(on) => Some(on),
            Value::Int(value) => Some(value != 0),
            _ => None,
        }
    }

    fn text(&self, number: u16) -> Option<String> {
        match self.get(number)? {
            Value::Text(text) => Some(text),
            _ => None,
        }
    }
}

/// The attributes of an element.
#[derive(Default)]
struct Attrs(String);

impl Attrs {
    fn set(&mut self, name: &str, value: impl Display) {
        let _ = write!(self.0, r#" {name}="{value}""#);
    }

    fn maybe(&mut self, name: &str, value: Option<impl Display>) {
        if let Some(value) = value {
            self.set(name, value);
        }
    }
}

fn float(record: Record<'_>, at: usize) -> Option<f32> {
    record.u32(at).map(f32::from_bits).filter(|v| v.is_finite())
}

/// A number in the finer steps of the new format.
fn scaled(value: f32, by: f64) -> i32 {
    (f64::from(value) * by).round() as i32
}

/// A time in milliseconds, or one without an end.
fn time(value: i32) -> String {
    if value == FOREVER {
        "indefinite".into()
    } else {
        value.max(0).to_string()
    }
}

struct Timeline<'c, 's, 'b, 'a> {
    cast: &'c Cast<'s, 'b, 'a>,
    /// Steps are numbered in the order they are stored.
    next_id: Cell<u32>,
    written: RefCell<HashSet<u32>>,
    waited_for: RefCell<HashSet<u32>>,
}

pub fn to_xml<'a>(cast: &Cast<'_, '_, 'a>, tag: Record<'a>, root: Record<'a>) -> Option<String> {
    // A slide without animations can still have the root.
    root.child(TIME_NODE)?;
    let line = Timeline {
        cast,
        next_id: Cell::new(1),
        written: RefCell::default(),
        waited_for: RefCell::default(),
    };
    let steps = line.node(root, 0)?;
    let builds = tag
        .child(BUILDS)
        .map(|list| line.builds(list))
        .unwrap_or_default();
    // PowerPoint does not open a slide where a step waits for one that is not there.
    if !line.waited_for.borrow().is_subset(&line.written.borrow()) {
        cast.lose();
        return None;
    }
    Some(format!(
        "<p:timing><p:tnLst>{steps}</p:tnLst>{builds}</p:timing>"
    ))
}

impl<'a> Timeline<'_, '_, '_, 'a> {
    /// A step with everything inside it. Nothing when it no longer does anything.
    fn node(&self, node: Record<'a>, depth: usize) -> Option<String> {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        let made = self.try_node(node, id, depth);
        if made.is_some() {
            self.written.borrow_mut().insert(id);
        } else {
            self.cast.lose();
        }
        made
    }

    fn try_node(&self, node: Record<'a>, id: u32, depth: usize) -> Option<String> {
        if depth > MAX_DEPTH || !self.cast.sheet.book.spend(4) {
            return None;
        }
        let atom = node.child(NODE_ATOM)?;
        let kind = if atom.u32(28)? & 8 != 0 {
            atom.u32(8)?
        } else {
            0
        };
        if kind > 1 {
            return self.action(node, atom, Some(id));
        }
        let mut inside = String::new();
        let mut is_empty = true;
        for child in node.named(TIME_NODE) {
            is_empty = false;
            inside.extend(self.node(child, depth + 1));
        }
        if inside.is_empty() && !is_empty {
            return None;
        }
        let step = self.step(node, atom, Some(id), &inside)?;
        if kind == 0 {
            return Some(format!("<p:par>{step}</p:par>"));
        }
        let mut attrs = Attrs::default();
        if let Some(order) = node.child(SEQUENCE) {
            let flags = order.u32(16)?;
            let used = |bit: u32, at: usize| flags >> bit & 1 != 0 && order.u32(at) == Some(1);
            if used(0, 0) {
                attrs.set("concurrent", 1);
            }
            if used(2, 8) {
                attrs.set("prevAc", "skipTimed");
            }
            if used(1, 4) {
                attrs.set("nextAc", "seek");
            }
        }
        Some(format!(
            "<p:seq{}>{step}{}{}</p:seq>",
            attrs.0,
            self.conditions(node, PREVIOUS, "prevCondLst")?,
            self.conditions(node, NEXT, "nextCondLst")?
        ))
    }

    /// The `p:cTn` element: when a step runs and for how long.
    fn step(
        &self,
        node: Record<'a>,
        atom: Record<'a>,
        id: Option<u32>,
        inside: &str,
    ) -> Option<String> {
        let settings = Settings(node.child(PROPERTIES));
        let flags = atom.u32(28)?;
        let begin = self.conditions(node, BEGIN, "stCondLst")?;
        let mut attrs = Attrs::default();
        attrs.maybe("id", id);
        attrs.maybe("presetID", settings.int(9));
        attrs.maybe("presetClass", settings.name(11, &CLASSES, 1));
        attrs.maybe("presetSubtype", settings.int(10));
        if flags & 16 != 0 {
            attrs.set("dur", time(atom.i32(24)?));
        }
        for change in node.named(MODIFIER) {
            modify(&mut attrs, change);
        }
        if flags & 2 != 0 {
            let restart = match atom.u32(4)? {
                1 => "always",
                2 => "whenNotActive",
                _ => "never",
            };
            attrs.set("restart", restart);
        }
        if flags & 1 != 0 {
            let fill = match atom.u32(12)? {
                1 | 4 => "remove",
                2 => "transition",
                _ => "hold",
            };
            attrs.set("fill", fill);
        }
        attrs.maybe("tmFilter", settings.text(16).map(|t| escape(&t)));
        attrs.maybe("evtFilter", settings.text(17).map(|t| escape(&t)));
        if settings.int(2) == Some(1) {
            attrs.set("display", 0);
        }
        // A step that waits for the effect it belongs to runs on the same click.
        let relation = match settings.int(5) {
            Some(_) if begin.contains("<p:tn ") => Some("sameClick"),
            _ => settings.name(5, &["sameClick", "lastClick", "nextClick"], 0),
        };
        attrs.maybe("masterRel", relation);
        attrs.maybe("grpId", settings.int(19).filter(|n| *n >= 0));
        if settings.is_on(13) == Some(true) {
            attrs.set("afterEffect", 1);
        }
        attrs.maybe("nodeType", settings.name(20, &ROLES, 1));
        if settings.is_on(21) == Some(true) {
            attrs.set("nodePh", 1);
        }

        let mut inner = begin;
        inner.push_str(&self.conditions(node, END, "endCondLst")?);
        inner.push_str(&self.conditions(node, END_TOGETHER, "endSync")?);
        inner.extend(node.child(ITERATE).and_then(iterate));
        if !inside.is_empty() {
            let _ = write!(inner, "<p:childTnLst>{inside}</p:childTnLst>");
        }
        let mut more = String::new();
        for sub in node.named(SUB_NODE) {
            match self.sub_node(sub) {
                Some(xml) => more.push_str(&xml),
                None => self.cast.lose(),
            }
        }
        if !more.is_empty() {
            let _ = write!(inner, "<p:subTnLst>{more}</p:subTnLst>");
        }
        Some(format!("<p:cTn{}>{inner}</p:cTn>", attrs.0))
    }

    /// What happens along with an effect or after it, such as a sound.
    fn sub_node(&self, node: Record<'a>) -> Option<String> {
        if !self.cast.sheet.book.spend(2) {
            return None;
        }
        self.action(node, node.child(NODE_ATOM)?, None)
    }

    /// The conditions of one kind as an element with this name. Nothing when they wait for a shape
    /// that is gone.
    fn conditions(&self, node: Record<'a>, kind: u16, name: &str) -> Option<String> {
        let mut list = String::new();
        for condition in node
            .named(CONDITIONS)
            .filter(|r| r.instance == kind)
            .take(1_000)
        {
            let atom = condition.child(CONDITION)?;
            let mut attrs = Attrs::default();
            let event = EVENTS.get(atom.u32(4)? as usize).filter(|e| !e.is_empty());
            attrs.maybe("evt", event);
            attrs.set("delay", time(atom.i32(12)?));
            let of = match atom.u32(0)? {
                1 => self.target(condition.child(TARGET)?)?,
                2 => {
                    let id = atom.u32(8)?;
                    self.waited_for.borrow_mut().insert(id);
                    format!(r#"<p:tn val="{id}"/>"#)
                }
                3 => r#"<p:rtn val="all"/>"#.into(),
                _ => String::new(),
            };
            if kind == END_TOGETHER {
                return Some(format!("<p:{name}{}>{of}</p:{name}>", attrs.0));
            }
            let _ = write!(list, "<p:cond{}>{of}</p:cond>", attrs.0);
        }
        Some(if list.is_empty() {
            list
        } else {
            format!("<p:{name}>{list}</p:{name}>")
        })
    }

    /// The `p:tgtEl` element, when its shape is on the slide.
    fn target(&self, target: Record<'a>) -> Option<String> {
        if target.child(VISUAL_PAGE).is_some() {
            return Some("<p:tgtEl><p:sldTgt/></p:tgtEl>".into());
        }
        let atom = target.child(VISUAL_SHAPE)?;
        let (part, old) = (atom.u32(0)?, atom.u32(8)?);
        if atom.u32(4)? == 2 {
            let sheet = self.cast.sheet;
            let (rel, name) = sheet.book.sound(sheet.part, old)?;
            return Some(format!(
                r#"<p:tgtEl><p:sndTgt r:embed="{rel}" name="{}"/></p:tgtEl>"#,
                escape(&name)
            ));
        }
        let inner = match part {
            // Charts become one picture, which can only appear as a whole.
            5 if atom.u32(12)? != 0 => return None,
            2 => self.letters(old, atom.u32(12)? as usize, atom.u32(16)? as usize)?,
            6 => "<p:bg/>".into(),
            8 => {
                let last = self.cast.paragraphs(old).len().checked_sub(1)?;
                paragraphs_xml(0, last)
            }
            _ => String::new(),
        };
        let id = self.cast.sheet.shown_id(old)?;
        Some(format!(
            r#"<p:tgtEl><p:spTgt spid="{id}">{inner}</p:spTgt></p:tgtEl>"#
        ))
    }

    /// A part of a shape's text, as whole paragraphs when it is some.
    fn letters(&self, shape: u32, from: usize, to: usize) -> Option<String> {
        let all = self.cast.paragraphs(shape);
        let after = |at: usize| all.partition_point(|(range, _)| range.start <= at);
        let first = after(from).checked_sub(1)?;
        let last = after(to.saturating_sub(1).max(from)).checked_sub(1)?;
        let end = all[last].0.end;
        Some(
            if all[first].0.start == from && (end..=end + 1).contains(&to) {
                paragraphs_xml(first, last)
            } else {
                let to = to.min(end).max(from);
                format!(r#"<p:txEl><p:charRg st="{from}" end="{to}"/></p:txEl>"#)
            },
        )
    }

    /// A step that changes something, or plays something.
    fn action(&self, node: Record<'a>, atom: Record<'a>, id: Option<u32>) -> Option<String> {
        let step = self.step(node, atom, id, "")?;
        if atom.u32(8)? == 4 {
            return self.media(node, &step);
        }
        let behavior = node
            .children()
            .find(|r| (ANIMATE..=COMMAND).contains(&r.kind))?;
        let head = behavior.child(behavior.kind + TO_ATOM)?;
        let common = self.common(behavior, &step)?;
        match behavior.kind {
            ANIMATE => animate(behavior, head, &common),
            COLOR => color(behavior, head, &common),
            EFFECT => effect(behavior, head, &common),
            MOTION => motion(behavior, head, &common),
            ROTATION => rotation(head, &common),
            SCALE => scale(head, &common),
            SET => set(behavior, head, &common),
            _ => command(behavior, head, &common),
        }
    }

    /// What all changes have in common: the shape and the names of what changes.
    fn common(&self, behavior: Record<'a>, step: &str) -> Option<String> {
        let common = behavior.child(BEHAVIOR)?;
        let atom = common.child(BEHAVIOR + TO_ATOM)?;
        let flags = atom.u32(0)?;
        let settings = Settings(common.child(PROPERTIES));
        let mut attrs = Attrs::default();
        if flags & 1 != 0 {
            attrs.set("additive", if atom.u32(4)? == 1 { "sum" } else { "base" });
        }
        attrs.maybe("rctx", settings.text(2).map(|t| escape(&t)));
        if settings.int(6) == Some(1) {
            attrs.set("override", "childStyle");
        }
        let mut names = String::new();
        let list = common.child(NAMES).filter(|_| flags & 4 != 0);
        for name in list.into_iter().flat_map(|l| l.named(VALUE)).take(8) {
            if let Some(Value::Text(name)) = Value::read(name) {
                let _ = write!(names, "<p:attrName>{}</p:attrName>", escape(&name));
            }
        }
        if names.is_empty() && behavior.kind == MOTION {
            names.push_str("<p:attrName>ppt_x</p:attrName><p:attrName>ppt_y</p:attrName>");
        }
        if !names.is_empty() {
            names = format!("<p:attrNameLst>{names}</p:attrNameLst>");
        }
        let target = self.target(common.child(TARGET)?)?;
        Some(format!(
            "<p:cBhvr{}>{step}{target}{names}</p:cBhvr>",
            attrs.0
        ))
    }

    fn media(&self, node: Record<'a>, step: &str) -> Option<String> {
        let target = node.child(TARGET)?;
        let settings = Settings(node.child(PROPERTIES));
        let shape = target.child(VISUAL_SHAPE)?;
        let name = if shape.u32(4)? == 2 {
            "audio"
        } else {
            self.cast.player(shape.u32(8)?)?
        };
        let mut attrs = Attrs::default();
        if let Some(Value::Float(volume)) = settings.get(22) {
            attrs.set("vol", scaled(volume.clamp(0.0, 1.0), 100_000.0));
        }
        if settings.is_on(23) == Some(true) {
            attrs.set("mute", 1);
        }
        attrs.maybe("numSld", settings.int(15).filter(|n| *n > 0));
        if settings.is_on(18) == Some(true) {
            attrs.set("showWhenStopped", 0);
        }
        let screen = if name == "video" && settings.is_on(26) == Some(true) {
            r#" fullScrn="1""#
        } else {
            ""
        };
        let target = self.target(target)?;
        Some(format!(
            "<p:{name}{screen}><p:cMediaNode{}>{step}{target}</p:cMediaNode></p:{name}>",
            attrs.0
        ))
    }

    /// How the text of each shape is split up.
    fn builds(&self, list: Record<'a>) -> String {
        let mut out = String::new();
        let mut done = HashSet::new();
        for build in list.named(TEXT_BUILD) {
            if !self.cast.sheet.book.spend(1) {
                break;
            }
            if let Some(xml) = self.build(build, &mut done) {
                out.push_str(&xml);
            }
        }
        if out.is_empty() {
            return out;
        }
        format!("<p:bldLst>{out}</p:bldLst>")
    }

    fn build(&self, build: Record<'a>, done: &mut HashSet<(u32, u32)>) -> Option<String> {
        let (atom, text) = (build.child(BUILD_ATOM)?, build.child(TEXT_BUILD_ATOM)?);
        let (group, old) = (atom.u32(4)?, atom.u32(8)?);
        let shape = self.cast.sheet.shown_id(old)?;
        if !self.cast.has_text(old) || !done.insert((shape, group)) {
            return None;
        }
        let mut attrs = Attrs::default();
        attrs.set("spid", shape);
        attrs.set("grpId", group);
        if atom.u8(13)? != 0 {
            attrs.set("uiExpand", 1);
        }
        match text.u32(0)? {
            0 => attrs.set("build", "allAtOnce"),
            1 => {
                attrs.set("build", "p");
                attrs.set("bldLvl", text.u32(4)?.clamp(1, 9));
            }
            2 => attrs.set("build", "cust"),
            _ => {}
        }
        if text.u8(8)? != 0 {
            attrs.set("animBg", 1);
        }
        if text.u8(9)? != 0 {
            attrs.set("rev", 1);
        }
        if text.u8(11)? != 0 {
            attrs.set("advAuto", text.u32(12)?);
        }
        let templates = self.templates(build);
        Some(format!("<p:bldP{}>{templates}</p:bldP>", attrs.0))
    }

    /// The effects that masters give to each level of text.
    fn templates(&self, build: Record<'a>) -> String {
        if self.cast.sheet.role == Role::Slide {
            return String::new();
        }
        let mut out = String::new();
        let mut level = None;
        for record in build.children().take(64) {
            match record.kind {
                BUILD_LEVEL => level = record.u32(0).filter(|l| *l <= 9),
                TIME_NODE => {
                    if let (Some(level), Some(step)) = (level.take(), self.node(record, 1)) {
                        let _ = write!(
                            out,
                            r#"<p:tmpl lvl="{level}"><p:tnLst>{step}</p:tnLst></p:tmpl>"#
                        );
                    }
                }
                _ => {}
            }
        }
        if out.is_empty() {
            return out;
        }
        format!("<p:tmplLst>{out}</p:tmplLst>")
    }
}

/// Whole paragraphs of a shape's text.
pub fn paragraphs_xml(first: usize, last: usize) -> String {
    format!(r#"<p:txEl><p:pRg st="{first}" end="{last}"/></p:txEl>"#)
}

fn modify(attrs: &mut Attrs, change: Record<'_>) {
    let Some(bits) = change.u32(4) else { return };
    let value = f32::from_bits(bits);
    // The largest number there is means without end.
    let count = |by: f64| match value {
        _ if value.is_nan() || value <= 0.0 => None,
        _ if value > 1e6 => Some("indefinite".to_owned()),
        _ => Some(scaled(value, by).to_string()),
    };
    let part = || (value > 0.0).then(|| scaled(value.min(1.0), 100_000.0));
    match change.u32(0) {
        Some(0) => attrs.maybe("repeatCount", count(1_000.0)),
        Some(1) => attrs.maybe("repeatDur", count(1.0)),
        Some(2) if value > 0.0 && value < 1_000.0 => attrs.set("spd", scaled(value, 100_000.0)),
        Some(3) => attrs.maybe("accel", part()),
        Some(4) => attrs.maybe("decel", part()),
        Some(5) if bits != 0 => attrs.set("autoRev", 1),
        _ => {}
    }
}

/// Effects that run word by word or letter by letter.
fn iterate(atom: Record<'_>) -> Option<String> {
    let flags = atom.u32(16)?;
    let field = |bit: u32, at: usize| (flags >> bit & 1 != 0).then(|| atom.u32(at)).flatten();
    let kind = match field(1, 4)? {
        1 => "wd",
        2 => "lt",
        _ => return None,
    };
    let backwards = if field(0, 8) == Some(0) {
        r#" backwards="1""#
    } else {
        ""
    };
    let interval = field(2, 0).unwrap_or(0).min(i32::MAX as u32 / 100);
    let interval = if field(3, 12) == Some(1) {
        format!(r#"<p:tmPct val="{}"/>"#, interval * 100)
    } else {
        format!(r#"<p:tmAbs val="{interval}"/>"#)
    };
    Some(format!(
        r#"<p:iterate type="{kind}"{backwards}>{interval}</p:iterate>"#
    ))
}

fn animate(behavior: Record<'_>, atom: Record<'_>, common: &str) -> Option<String> {
    let flags = atom.u32(4)?;
    let has = |bit: u32| flags >> bit & 1 != 0;
    let text = |number: u16| match Value::read(behavior.child_of(VALUE, number)?)? {
        Value::Text(text) => Some(escape(&text)),
        Value::Int(value) => Some(value.to_string()),
        Value::Float(value) => Some(value.to_string()),
        Value::Bool(_) => None,
    };
    let points = behavior.child(KEY_POINTS).filter(|_| has(4));
    let points = points.map(key_points).unwrap_or_default();
    let mut attrs = Attrs::default();
    if points.is_empty() {
        if has(2) {
            attrs.maybe("to", text(3));
        } else if has(0) {
            attrs.maybe("by", text(1));
        }
        if has(1) {
            attrs.maybe("from", text(2));
        }
    }
    if has(3) {
        let modes = ["discrete", "lin", "fmla"];
        attrs.maybe("calcmode", modes.get(atom.u32(0)? as usize));
    }
    if has(5) {
        let kinds = ["str", "num", "clr"];
        attrs.maybe("valueType", kinds.get(atom.u32(8)? as usize));
    }
    Some(format!("<p:anim{}>{common}{points}</p:anim>", attrs.0))
}

/// The values that a property has along the way.
fn key_points(list: Record<'_>) -> String {
    struct Point {
        time: i32,
        formula: Option<String>,
        value: String,
    }
    let mut points: Vec<Point> = Vec::new();
    for record in list.children().take(3_000) {
        match (record.kind, points.last_mut()) {
            (KEY_POINT, _) => points.push(Point {
                time: record.i32(0).unwrap_or(0),
                formula: None,
                value: String::new(),
            }),
            (VALUE, Some(point)) => match (record.instance, Value::read(record)) {
                (0, Some(value)) => point.value = format!("<p:val>{}</p:val>", value.to_xml()),
                (1, Some(Value::Text(formula))) => point.formula = Some(escape(&formula)),
                _ => {}
            },
            _ => {}
        }
    }
    let gaps = points.len().saturating_sub(1).max(1) as i32;
    let mut out = String::new();
    for (i, point) in points.iter().enumerate() {
        let time = if (0..=1_000).contains(&point.time) {
            point.time * 100
        } else {
            i as i32 * 100_000 / gaps
        };
        let mut attrs = Attrs::default();
        attrs.set("tm", time);
        attrs.maybe("fmla", point.formula.as_ref());
        let _ = write!(out, "<p:tav{}>{}</p:tav>", attrs.0, point.value);
    }
    if out.is_empty() {
        return out;
    }
    format!("<p:tavLst>{out}</p:tavLst>")
}

fn color(behavior: Record<'_>, atom: Record<'_>, common: &str) -> Option<String> {
    let flags = atom.u32(0)?;
    let has = |bit: u32| flags >> bit & 1 != 0;
    let settings = Settings(behavior.child(BEHAVIOR).and_then(|b| b.child(PROPERTIES)));
    let space = if has(3) && settings.int(4) == Some(1) {
        "hsl"
    } else {
        "rgb"
    };
    let turn = if has(4) && settings.int(5) == Some(1) {
        "ccw"
    } else {
        "cw"
    };
    let part = |at: usize| atom.i32(at).map(|v| v.clamp(-255, 255));
    let color = |at: usize| {
        let [a, b, c] = [part(at + 4)?, part(at + 8)?, part(at + 12)?];
        let color = match atom.u32(at)? {
            0 => super::props::Color::Rgb([a, b, c].map(|v| v.max(0) as u8)),
            2 => super::props::Color::Scheme(a.clamp(0, 7) as u8),
            _ => return None,
        };
        Some(color.to_xml())
    };
    let mut change = String::new();
    if has(0) && !has(2) {
        let share = |at: usize| Some(i64::from(part(at)?) * 100_000 / 255);
        let by = match atom.u32(4)? {
            0 => format!(
                r#"<p:rgb r="{}" g="{}" b="{}"/>"#,
                share(8)?,
                share(12)?,
                share(16)?
            ),
            1 => format!(
                r#"<p:hsl h="{}" s="{}" l="{}"/>"#,
                i64::from(part(8)?) * 21_600_000 / 255,
                share(12)?,
                share(16)?
            ),
            _ => return None,
        };
        let _ = write!(change, "<p:by>{by}</p:by>");
    }
    if has(1) {
        let _ = write!(change, "<p:from>{}</p:from>", color(20)?);
    }
    if has(2) {
        let _ = write!(change, "<p:to>{}</p:to>", color(36)?);
    }
    Some(format!(
        r#"<p:animClr clrSpc="{space}" dir="{turn}">{common}{change}</p:animClr>"#
    ))
}

fn effect(behavior: Record<'_>, atom: Record<'_>, common: &str) -> Option<String> {
    let flags = atom.u32(0)?;
    let is_out = flags & 1 != 0 && atom.u32(4)? == 1;
    let mut attrs = Attrs::default();
    attrs.set("transition", if is_out { "out" } else { "in" });
    if flags & 2 != 0
        && let Some(Value::Text(name)) = behavior.child_of(VALUE, 1).and_then(Value::read)
    {
        attrs.set("filter", escape(&name));
    }
    let progress = behavior.child_of(VALUE, 2).filter(|_| flags & 4 != 0);
    let progress = progress
        .and_then(Value::read)
        .map(|value| format!("<p:progress>{}</p:progress>", value.to_xml()))
        .unwrap_or_default();
    Some(format!(
        "<p:animEffect{}>{common}{progress}</p:animEffect>",
        attrs.0
    ))
}

fn motion(behavior: Record<'_>, atom: Record<'_>, common: &str) -> Option<String> {
    let flags = atom.u32(0)?;
    // PowerPoint always stores the path. What the other fields measure is not written down.
    let path = behavior.child_of(VALUE, 1).filter(|_| flags & 16 != 0)?;
    let Value::Text(path) = Value::read(path)? else {
        return None;
    };
    let settings = Settings(behavior.child(BEHAVIOR).and_then(|b| b.child(PROPERTIES)));
    let mut attrs = Attrs::default();
    let is_on_slide = flags & 8 != 0 && atom.u32(28)? < 2;
    attrs.set("origin", if is_on_slide { "parent" } else { "layout" });
    attrs.set("path", escape(&path));
    let is_fixed = settings.is_on(3) == Some(false);
    attrs.set("pathEditMode", if is_fixed { "fixed" } else { "relative" });
    attrs.maybe("ptsTypes", settings.text(10).map(|t| escape(&t)));
    Some(format!("<p:animMotion{}>{common}</p:animMotion>", attrs.0))
}

fn rotation(atom: Record<'_>, common: &str) -> Option<String> {
    let flags = atom.u32(0)?;
    let angle = |at: usize| Some(scaled(float(atom, at)?, 60_000.0));
    let mut attrs = Attrs::default();
    if flags & 4 != 0 {
        attrs.set("to", angle(12)?);
    } else if flags & 1 != 0 {
        let is_left = flags & 8 != 0 && atom.u32(16)? == 1;
        let by = angle(4)?;
        attrs.set("by", if is_left { -by.saturating_abs() } else { by });
    } else {
        attrs.set("to", 21_600_000);
    }
    if flags & 2 != 0 {
        attrs.set("from", angle(8)?);
    }
    Some(format!("<p:animRot{}>{common}</p:animRot>", attrs.0))
}

fn scale(atom: Record<'_>, common: &str) -> Option<String> {
    let flags = atom.u32(0)?;
    let size = |name: &str, at: usize| {
        let (x, y) = (float(atom, at)?, float(atom, at + 4)?);
        let (x, y) = (scaled(x, 1_000.0), scaled(y, 1_000.0));
        Some(format!(r#"<p:{name} x="{x}" y="{y}"/>"#))
    };
    let mut change = String::new();
    if flags & 5 == 1 {
        change.push_str(&size("by", 4)?);
    }
    if flags & 2 != 0 {
        change.push_str(&size("from", 12)?);
    }
    if flags & 4 != 0 {
        change.push_str(&size("to", 20)?);
    } else if flags & 1 == 0 {
        change.push_str(r#"<p:to x="100000" y="100000"/>"#);
    }
    let zoom = if flags & 8 != 0 && atom.u8(28)? == 0 {
        r#" zoomContents="0""#
    } else {
        ""
    };
    Some(format!("<p:animScale{zoom}>{common}{change}</p:animScale>"))
}

fn set(behavior: Record<'_>, atom: Record<'_>, common: &str) -> Option<String> {
    let to = behavior
        .child_of(VALUE, 1)
        .filter(|_| atom.u32(0).is_some_and(|f| f & 1 != 0));
    let to = to
        .and_then(Value::read)
        .map(|value| format!("<p:to>{}</p:to>", value.to_xml()))
        .unwrap_or_default();
    Some(format!("<p:set>{common}{to}</p:set>"))
}

fn command(behavior: Record<'_>, atom: Record<'_>, common: &str) -> Option<String> {
    let flags = atom.u32(0)?;
    let kind = match atom.u32(4)? {
        _ if flags & 1 == 0 => "call",
        0 => "evt",
        2 => "verb",
        _ => "call",
    };
    let Value::Text(name) = Value::read(behavior.child_of(VALUE, 1)?)? else {
        return None;
    };
    Some(format!(
        r#"<p:cmd type="{kind}" cmd="{}">{common}</p:cmd>"#,
        escape(&name)
    ))
}
