//! How one slide gives way to the next: `p:transition`, also in its newer forms.

use super::mask::{Edge, Filter};
use super::shade::{self, P14, Shade};
use super::sound::Sound;
use crate::slides::edit::Args;
use crate::slides::xml::{Element, Node, snippet};

const P159: &str = "http://schemas.microsoft.com/office/powerpoint/2015/09/main";
const MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const MAX_SECONDS: f32 = 3600.0;

/// A transition that edits can set.
#[derive(Debug, Clone, Copy)]
pub struct TransitionInfo {
    pub name: &'static str,
    /// The name people see.
    pub label: &'static str,
    /// The first one is the usual one.
    pub directions: &'static [&'static str],
    pub group: TransitionGroup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionGroup {
    Subtle,
    Exciting,
    /// Only the content moves.
    Content,
}

impl TransitionGroup {
    pub const ALL: [Self; 3] = [Self::Subtle, Self::Exciting, Self::Content];
}

/// The ones that only place, clip, and fade the slides.
const PLAIN: &[(&str, &str, &[&str])] = &[
    ("none", "None", &[]),
    ("cut", "Cut", &["smoothly", "through_black"]),
    ("fade", "Fade", &["smoothly", "through_black"]),
    ("morph", "Morph", &["by_object", "by_word", "by_character"]),
    ("push", "Push", FROM),
    (
        "wipe",
        "Wipe",
        &["from_right", "from_left", "from_top", "from_bottom"],
    ),
    (
        "split",
        "Split",
        &[
            "vertical_out",
            "vertical_in",
            "horizontal_in",
            "horizontal_out",
        ],
    ),
    (
        "reveal",
        "Reveal",
        &[
            "from_right",
            "from_left",
            "through_black_from_right",
            "through_black_from_left",
        ],
    ),
    ("cover", "Cover", FROM_ALL),
    ("uncover", "Uncover", FROM_ALL),
    ("random_bars", "Random bars", &["vertical", "horizontal"]),
    ("shape", "Shape", &["circle", "diamond", "plus"]),
    ("zoom", "Zoom", &["in", "out"]),
    ("wheel", "Clock", SPOKES),
    ("wheel_reverse", "Clock, backwards", SPOKES),
    ("wedge", "Wedge", &[]),
    (
        "strips",
        "Strips",
        &[
            "from_top_right",
            "from_bottom_right",
            "from_top_left",
            "from_bottom_left",
        ],
    ),
    ("blinds", "Blinds", &["vertical", "horizontal"]),
    ("checkerboard", "Checkerboard", &["across", "down"]),
    ("dissolve", "Dissolve", &[]),
    ("random", "Random", &[]),
];
const FROM: &[&str] = &["from_bottom", "from_left", "from_right", "from_top"];
const SPOKES: &[&str] = &["1", "2", "3", "4", "8"];
const FROM_ALL: &[&str] = &[
    "from_right",
    "from_left",
    "from_top",
    "from_bottom",
    "from_top_left",
    "from_top_right",
    "from_bottom_left",
    "from_bottom_right",
];

/// Every transition that edits can set, with "none" first.
pub fn transitions() -> impl Iterator<Item = TransitionInfo> {
    let plain = PLAIN
        .iter()
        .map(|(name, label, directions)| TransitionInfo {
            name,
            label,
            directions,
            group: TransitionGroup::Subtle,
        });
    let others = shade::ROWS.iter().map(|row| TransitionInfo {
        name: row.name,
        label: row.label,
        directions: row.directions,
        group: if row.moves_content() {
            TransitionGroup::Content
        } else {
            TransitionGroup::Exciting
        },
    });
    plain.chain(others)
}

impl TransitionInfo {
    pub fn of(name: &str) -> Option<Self> {
        transitions().find(|own| own.name == name)
    }

    /// What it does in each of its directions.
    pub fn kinds(&self) -> Vec<TransitionKind> {
        let directions = if self.directions.is_empty() {
            &[""][..]
        } else {
            self.directions
        };
        let elements = directions.iter().map(|own| element(self.name, own));
        elements.filter_map(|e| read_kind(&e.ok()?).0).collect()
    }
}

/// How a morph matches text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MorphBy {
    Object,
    Word,
    Character,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TransitionKind {
    Cut {
        through_black: bool,
    },
    Fade {
        through_black: bool,
    },
    /// Uncovers the new slide part by part.
    Mask(Filter),
    /// The new slide comes in from an edge and pushes the old one out.
    Push(Edge),
    /// The new slide moves this far to the right and down, onto the old one,
    Cover((i8, i8)),
    /// or the old slide moves off the new one.
    Uncover((i8, i8)),
    /// Both drift away from the edge while they fade.
    Reveal {
        from: Edge,
        through_black: bool,
    },
    Zoom {
        inward: bool,
    },
    /// Bends or breaks the whole picture.
    Shade(Shade),
    /// Shapes that both slides have move to their new place.
    Morph(MorphBy),
    /// One of the others, chosen again for every show.
    Random,
}

impl TransitionKind {
    /// What a random transition is this time. `seed` can be any number.
    pub fn settled(self, seed: u64) -> Self {
        if self != Self::Random {
            return self;
        }
        let usable: Vec<TransitionInfo> = transitions()
            .filter(|own| !matches!(own.name, "none" | "cut" | "random" | "morph"))
            .collect();
        let count = usable.len() as u64;
        let own = usable.get((seed % count) as usize);
        let kinds = own.map(TransitionInfo::kinds).unwrap_or_default();
        let at = (seed / count) % kinds.len().max(1) as u64;
        let own = kinds.get(at as usize).copied();
        own.unwrap_or(Self::Fade {
            through_black: false,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Transition {
    /// `None` when the slide only appears.
    pub kind: Option<TransitionKind>,
    /// As in [`transitions`], or the name in the file when it is not one of those.
    pub name: String,
    pub direction: Option<&'static str>,
    /// Seconds.
    pub duration: f32,
    pub on_click: bool,
    /// Goes on by itself after this many seconds.
    pub after: Option<f32>,
    pub sound: Option<Sound>,
}

/// Where a movement starts when it goes the way `dir` says.
fn edge(dir: &str) -> Edge {
    match dir.chars().next() {
        Some('u') => Edge::Bottom,
        Some('d') => Edge::Top,
        Some('r') => Edge::Left,
        _ => Edge::Right,
    }
}

fn from(edge: Edge) -> &'static str {
    match edge {
        Edge::Left => "from_left",
        Edge::Right => "from_right",
        Edge::Top => "from_top",
        Edge::Bottom => "from_bottom",
    }
}

fn way(direction: &str) -> &'static str {
    match direction {
        "from_left" => "r",
        "from_top" => "d",
        "from_bottom" => "u",
        _ => "l",
    }
}

/// Where something moves that comes from a side or corner, and how a file calls that.
fn way_of(direction: &str) -> ((i8, i8), String) {
    let x = i8::from(direction.contains("left")) - i8::from(direction.contains("right"));
    let y = i8::from(direction.contains("top")) - i8::from(direction.contains("bottom"));
    let across = ["l", "", "r"][usize::from((x + 1).unsigned_abs())];
    let down = ["u", "", "d"][usize::from((y + 1).unsigned_abs())];
    ((x, y), format!("{across}{down}"))
}

/// The transition in a slide, also inside of `mc:AlternateContent`, whose newest form comes first.
pub(crate) fn find(slide: &Element) -> Option<&Element> {
    slide.elements().find_map(|e| match e.local() {
        "transition" => Some(e),
        "AlternateContent" => e.elements().find_map(|branch| branch.child("transition")),
        _ => None,
    })
}

fn read_kind(e: &Element) -> (Option<TransitionKind>, String, Option<&'static str>) {
    let (kind, name, direction) = read_plain(e).unwrap_or_else(|| match shade::read(e) {
        Some((own, name, direction)) => (
            TransitionKind::Shade(own),
            name,
            direction.unwrap_or_default().to_owned(),
        ),
        // One from a later version than this knows.
        None => (
            TransitionKind::Fade {
                through_black: false,
            },
            "",
            String::new(),
        ),
    });
    if name.is_empty() {
        let name = e.attr("prst").unwrap_or(e.local()).to_owned();
        return (Some(kind), name, None);
    }
    let own = TransitionInfo::of(name);
    let own = own.and_then(|own| own.directions.iter().find(|own| **own == direction));
    (Some(kind), name.to_owned(), own.copied())
}

fn read_plain(e: &Element) -> Option<(TransitionKind, &'static str, String)> {
    use TransitionKind as Kind;
    let dir = e.attr("dir").unwrap_or_default();
    let upright = dir == "vert";
    let lie = if upright { "vertical" } else { "horizontal" };
    let inward = dir == "in";
    let through_black = e.flag("thruBlk").unwrap_or(false);
    let dark = if through_black {
        "through_black"
    } else {
        "smoothly"
    };
    let edge = edge(dir);
    let side = || {
        let own = FROM_ALL.iter().find(|own| way_of(own).1 == dir);
        *own.unwrap_or(&"from_right")
    };
    let mask = |name, filter, direction: &str| (Kind::Mask(filter), name, direction.to_owned());
    Some(match e.local() {
        "cut" => (Kind::Cut { through_black }, "cut", dark.into()),
        "fade" => (Kind::Fade { through_black }, "fade", dark.into()),
        "push" => (Kind::Push(edge), "push", from(edge).into()),
        "cover" => (Kind::Cover(way_of(side()).0), "cover", side().into()),
        "pull" => (Kind::Uncover(way_of(side()).0), "uncover", side().into()),
        "reveal" => {
            let direction = if through_black {
                format!("through_black_{}", from(edge))
            } else {
                from(edge).to_owned()
            };
            let kind = Kind::Reveal {
                from: edge,
                through_black,
            };
            (kind, "reveal", direction)
        }
        "wipe" => mask("wipe", Filter::Wipe(edge), from(edge)),
        "split" => {
            let upright = e.attr("orient") == Some("vert");
            let direction = match (upright, inward) {
                (true, true) => "vertical_in",
                (true, false) => "vertical_out",
                (false, true) => "horizontal_in",
                (false, false) => "horizontal_out",
            };
            mask("split", Filter::Barn { upright, inward }, direction)
        }
        "randomBar" => mask("random_bars", Filter::RandomBars { upright }, lie),
        "blinds" => mask("blinds", Filter::Blinds { upright }, lie),
        "checker" => {
            let direction = if upright { "down" } else { "across" };
            mask(
                "checkerboard",
                Filter::Checkerboard { down: upright },
                direction,
            )
        }
        "circle" => mask("shape", Filter::Circle { inward: false }, "circle"),
        "diamond" => mask("shape", Filter::Diamond { inward: false }, "diamond"),
        "plus" => mask("shape", Filter::Plus { inward: false }, "plus"),
        "wheel" | "wheelReverse" => {
            let spokes = e.attr("spokes").and_then(|n| n.parse().ok());
            let spokes = spokes.unwrap_or(4u8).clamp(1, 8);
            let (name, filter) = if e.is("wheel") {
                ("wheel", Filter::Wheel(spokes))
            } else {
                ("wheel_reverse", Filter::WheelReverse(spokes))
            };
            mask(name, filter, &spokes.to_string())
        }
        "wedge" => mask("wedge", Filter::Wedge, ""),
        "dissolve" => mask("dissolve", Filter::Dissolve, ""),
        "strips" => {
            let own = PLAIN.iter().find(|(name, ..)| *name == "strips")?;
            let direction = own.2.iter().find(|own| way_of(own).1 == dir);
            let direction = *direction.unwrap_or(&"from_bottom_right");
            let filter = Filter::Strips {
                right: direction.ends_with("right"),
                bottom: direction.contains("bottom"),
            };
            mask("strips", filter, direction)
        }
        "zoom" => {
            let direction = if inward { "in" } else { "out" };
            (Kind::Zoom { inward }, "zoom", direction.into())
        }
        "morph" => {
            let (by, direction) = match e.attr("option") {
                Some("byWord") => (MorphBy::Word, "by_word"),
                Some("byChar") => (MorphBy::Character, "by_character"),
                _ => (MorphBy::Object, "by_object"),
            };
            (Kind::Morph(by), "morph", direction.into())
        }
        "random" => (Kind::Random, "random", String::new()),
        _ => return None,
    })
}

impl Transition {
    pub(crate) fn read(slide: &Element) -> Option<Self> {
        let e = find(slide)?;
        let kind = e
            .elements()
            .find(|c| !matches!(c.local(), "sndAc" | "extLst"));
        let (kind, name, direction) = kind.map_or((None, "none".to_owned(), None), read_kind);
        let time = |raw: &str| {
            let ms: f32 = raw.trim().parse().ok()?;
            ms.is_finite()
                .then(|| (ms / 1000.0).clamp(0.0, MAX_SECONDS))
        };
        let usual = match e.attr("spd") {
            Some("slow") => 1.5,
            Some("med") => 0.75,
            _ => 0.5,
        };
        let is_cut = kind
            == Some(TransitionKind::Cut {
                through_black: false,
            });
        let duration = e.prefixed("dur").and_then(time).unwrap_or(usual);
        Some(Self {
            kind,
            name,
            direction,
            duration: if is_cut { 0.0 } else { duration },
            on_click: e.flag("advClick").unwrap_or(true),
            after: e.attr("advTm").and_then(time),
            sound: Sound::of_transition(e),
        })
    }
}

/// The element for a kind and direction from [`transitions`].
fn element(kind: &str, direction: &str) -> Result<Element, String> {
    if let Some(own) = shade::element(kind, direction) {
        return Ok(own);
    }
    let lie = |name: &str| {
        format!(
            r#"<p:{name} dir="{}"/>"#,
            if direction.starts_with("vert") {
                "vert"
            } else {
                "horz"
            }
        )
    };
    let source = match kind {
        "cut" if direction == "through_black" => r#"<p:cut thruBlk="1"/>"#.into(),
        "cut" | "dissolve" | "wedge" | "random" => format!("<p:{kind}/>"),
        "fade" if direction == "through_black" => r#"<p:fade thruBlk="1"/>"#.into(),
        "fade" => "<p:fade/>".into(),
        "push" | "wipe" => format!(r#"<p:{kind} dir="{}"/>"#, way(direction)),
        "cover" | "strips" => format!(r#"<p:{kind} dir="{}"/>"#, way_of(direction).1),
        "uncover" => format!(r#"<p:pull dir="{}"/>"#, way_of(direction).1),
        "reveal" => {
            let dark = if direction.starts_with("through_black") {
                r#" thruBlk="1""#
            } else {
                ""
            };
            let way = if direction.ends_with("left") {
                "r"
            } else {
                "l"
            };
            format!(r#"<p14:reveal xmlns:p14="{P14}"{dark} dir="{way}"/>"#)
        }
        "split" => {
            let (lie, way) = direction.split_once('_').unwrap_or(("vertical", "out"));
            let lie = if lie == "vertical" { "vert" } else { "horz" };
            format!(r#"<p:split orient="{lie}" dir="{way}"/>"#)
        }
        "random_bars" => lie("randomBar"),
        "blinds" => lie("blinds"),
        "checkerboard" => format!(
            r#"<p:checker dir="{}"/>"#,
            if direction == "down" { "vert" } else { "horz" }
        ),
        "shape" => format!("<p:{direction}/>"),
        "zoom" => format!(r#"<p:zoom dir="{direction}"/>"#),
        "wheel" => format!(r#"<p:wheel spokes="{direction}"/>"#),
        "wheel_reverse" => {
            format!(r#"<p14:wheelReverse xmlns:p14="{P14}" spokes="{direction}"/>"#)
        }
        "morph" => {
            let by = match direction {
                "by_word" => "byWord",
                "by_character" => "byChar",
                _ => "byObject",
            };
            format!(r#"<p159:morph xmlns:p159="{P159}" option="{by}"/>"#)
        }
        _ => return Err(format!("There is no transition '{kind}'.")),
    };
    snippet(&source)
}

/// What an edit sets. Fields that are missing stay as they are.
pub(crate) struct NewTransition<'a> {
    kind: Option<(&'a str, &'a str)>,
    duration: Option<f32>,
    on_click: Option<bool>,
    after: Option<Option<f32>>,
    /// A new `p:sndAc`, or none.
    pub sound: Option<Option<Element>>,
    loops: Option<bool>,
}

impl<'a> NewTransition<'a> {
    pub fn read(args: &Args<'a>) -> Result<Self, String> {
        let names: Vec<&str> = transitions().map(|own| own.name).collect();
        let kind = args.choice("type", &names)?;
        let kind = match kind.and_then(TransitionInfo::of) {
            None => {
                args.skip("direction");
                None
            }
            Some(own) if own.directions.is_empty() => Some((own.name, "")),
            Some(own) => {
                let direction = args.choice("direction", own.directions)?;
                Some((own.name, direction.unwrap_or(own.directions[0])))
            }
        };
        let speed = args.choice("speed", &["slow", "medium", "fast"])?;
        let speed = speed.map(|speed| match speed {
            "slow" => 1.5,
            "fast" => 0.5,
            _ => 0.75,
        });
        let duration = args.size("duration")?.or(speed);
        if duration.is_some_and(|d| d > 60.0) {
            return Err("'duration' can be at most 60 seconds.".into());
        }
        let after = args.size("advance_after_seconds")?;
        let never = args.flag("advance_by_itself")? == Some(false);
        let out = Self {
            kind,
            duration,
            on_click: args.flag("advance_on_click")?,
            after: if never { Some(None) } else { after.map(Some) },
            sound: None,
            loops: args.flag("loop_sound")?,
        };
        if out.kind.is_none()
            && out.duration.is_none()
            && out.on_click.is_none()
            && out.after.is_none()
            && out.loops.is_none()
            && args.get("sound").is_none()
        {
            return Err(format!("'type' must be one of: {}.", names.join(", ")));
        }
        Ok(out)
    }

    /// Puts the transition into a slide.
    pub fn write(&self, slide: &mut Element) -> Result<(), String> {
        let old = find(slide).cloned();
        let before = Transition::read(slide);
        slide.children.retain(|n| {
            !matches!(n, Node::Element(e) if e.is("transition")
                || e.is("AlternateContent") && e.elements().any(|b| b.child("transition").is_some()))
        });
        let kept = old.as_ref().map(|old| {
            let mut own = old
                .elements()
                .filter(|c| !matches!(c.local(), "sndAc" | "extLst"));
            own.next().cloned()
        });
        let inner = match self.kind {
            Some(("none", _)) => None,
            Some((kind, direction)) => Some(element(kind, direction)?),
            None => kept.flatten(),
        };
        let had = |f: fn(&Transition) -> Option<f32>| before.as_ref().and_then(f);
        let on_click = self
            .on_click
            .or(before.as_ref().map(|b| b.on_click))
            .unwrap_or(true);
        let after = self.after.unwrap_or_else(|| had(|b| b.after));
        let duration = self.duration.or_else(|| {
            if self.kind.is_some() {
                None
            } else {
                had(|b| Some(b.duration))
            }
        });
        let mut sound = match &self.sound {
            Some(new) => new.clone(),
            None => old.as_ref().and_then(|old| old.child("sndAc")).cloned(),
        };
        if let Some(loops) = self.loops {
            let start = sound.as_mut().and_then(|s| s.child_mut("stSnd"));
            let start = start.ok_or("'loop_sound' needs a sound. Give one in 'sound'.")?;
            if loops {
                start.set("loop", "1");
            } else {
                start.unset("loop");
            }
        }
        if inner.is_none() && after.is_none() && on_click && sound.is_none() {
            return Ok(());
        }
        let usual = |kind: &str| match kind {
            "morph" => 2.0,
            kind => shade::seconds(kind).unwrap_or(0.75),
        };
        let duration = duration.unwrap_or(self.kind.map_or(0.75, |(kind, _)| usual(kind)));
        let speed = if duration <= 0.5 {
            "fast"
        } else if duration < 1.0 {
            "med"
        } else {
            "slow"
        };
        let mut plain = Element::new("p:transition").with(&[("spd", speed)]);
        if !on_click {
            plain.set("advClick", "0");
        }
        if let Some(after) = after {
            plain.set("advTm", format!("{:.0}", after * 1000.0));
        }
        let Some(inner) = inner else {
            if let Some(sound) = sound {
                plain.push(sound);
            }
            slide.insert_after(BEFORE, plain);
            return Ok(());
        };
        // Older programs do not know the exact time, and some of the kinds.
        let is_old = inner.name.starts_with("p:");
        let needs = match inner.name.split_once(':') {
            Some(("p" | "p14", _)) | None => "p14".to_owned(),
            Some((prefix, _)) => format!("{prefix} p14"),
        };
        let mut new = plain.clone();
        new.set("p14:dur", format!("{:.0}", duration * 1000.0));
        let mut choice = Element::new("mc:Choice").with(&[("xmlns:p14", P14)]);
        for prefix in needs.split(' ').filter(|p| *p != "p14") {
            let key = format!("xmlns:{prefix}");
            let own = inner
                .attr(&key)
                .or(old.as_ref().and_then(|o| o.attr(&key)))
                .or(slide.attr(&key));
            let uri = own
                .map(str::to_owned)
                .or_else(|| (prefix == "p159").then(|| P159.to_owned()));
            choice.set(
                &key,
                uri.ok_or("This transition can only be changed by choosing another one.")?,
            );
        }
        choice.set("Requires", needs);
        let fallback = if is_old {
            inner.clone()
        } else {
            Element::new("p:fade")
        };
        for (holder, inner) in [(&mut new, inner), (&mut plain, fallback)] {
            holder.push(inner);
            if let Some(sound) = &sound {
                holder.push(sound.clone());
            }
        }
        choice.push(new);
        let mut out = Element::new("mc:AlternateContent").with(&[("xmlns:mc", MC)]);
        out.push(choice);
        out.push(Element::new("mc:Fallback")).push(plain);
        slide.insert_after(BEFORE, out);
        Ok(())
    }
}

/// What comes before the transition in a slide.
const BEFORE: &[&str] = &["cSld", "clrMapOvr"];
