//! How one slide gives way to the next: `p:transition`, also in its newer forms.

use super::mask::{Edge, Filter};
use crate::slides::edit::Args;
use crate::slides::xml::{Element, Node, snippet};

const P14: &str = "http://schemas.microsoft.com/office/powerpoint/2010/main";
const P159: &str = "http://schemas.microsoft.com/office/powerpoint/2015/09/main";
const MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const MAX_SECONDS: f32 = 3600.0;

/// The transitions that edits can set, with their directions. The first direction is the usual one.
pub const TRANSITIONS: &[(&str, &str, &[&str])] = &[
    ("none", "None", &[]),
    ("cut", "Cut", &[]),
    ("fade", "Fade", &["smoothly", "through_black"]),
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
    ("reveal", "Reveal", &["from_right", "from_left"]),
    (
        "cover",
        "Cover",
        &["from_right", "from_left", "from_top", "from_bottom"],
    ),
    (
        "uncover",
        "Uncover",
        &["from_right", "from_left", "from_top", "from_bottom"],
    ),
    ("random_bars", "Random bars", &["vertical", "horizontal"]),
    ("shape", "Shape", &["circle", "diamond", "plus"]),
    ("zoom", "Zoom", &["in", "out"]),
    ("wheel", "Wheel", &["1", "2", "3", "4", "8"]),
    ("blinds", "Blinds", &["vertical", "horizontal"]),
    ("checkerboard", "Checkerboard", &["across", "down"]),
    ("dissolve", "Dissolve", &[]),
    ("morph", "Morph", &[]),
];
const FROM: &[&str] = &["from_bottom", "from_left", "from_right", "from_top"];

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TransitionKind {
    Cut,
    Fade {
        through_black: bool,
    },
    /// Uncovers the new slide part by part.
    Mask(Filter),
    /// The new slide comes in from an edge. The old one is pushed out,
    Push(Edge),
    /// stays below,
    Cover(Edge),
    /// or leaves by itself. The edge is where the movement starts.
    Uncover(Edge),
    Reveal(Edge),
    Zoom {
        inward: bool,
    },
    /// Shapes that both slides have move to their new place.
    Morph,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Transition {
    /// `None` when the slide only appears.
    pub kind: Option<TransitionKind>,
    /// As in [`TRANSITIONS`], or the name in the file when it is not one of those.
    pub name: String,
    pub direction: Option<&'static str>,
    /// Seconds.
    pub duration: f32,
    pub on_click: bool,
    /// Goes on by itself after this many seconds.
    pub after: Option<f32>,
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

/// The transition in a slide, also inside of `mc:AlternateContent`, whose newest form comes first.
fn find(slide: &Element) -> Option<&Element> {
    slide.elements().find_map(|e| match e.local() {
        "transition" => Some(e),
        "AlternateContent" => e.elements().find_map(|branch| branch.child("transition")),
        _ => None,
    })
}

fn read_kind(e: &Element) -> (Option<TransitionKind>, String, Option<&'static str>) {
    let dir = e.attr("dir").unwrap_or_default();
    let upright = dir == "vert";
    let lie = if upright { "vertical" } else { "horizontal" };
    let inward = dir == "in";
    let mask = |name: &str, filter, direction| {
        (
            Some(TransitionKind::Mask(filter)),
            name.to_owned(),
            direction,
        )
    };
    let moves = |name: &str, kind: fn(Edge) -> TransitionKind| {
        let edge = edge(dir);
        (Some(kind(edge)), name.to_owned(), Some(from(edge)))
    };
    match e.local() {
        "cut" => (Some(TransitionKind::Cut), "cut".into(), None),
        "fade" => {
            let through_black = e.flag("thruBlk").unwrap_or(false);
            let direction = if through_black {
                "through_black"
            } else {
                "smoothly"
            };
            (
                Some(TransitionKind::Fade { through_black }),
                "fade".into(),
                Some(direction),
            )
        }
        "push" | "pan" | "ferris" | "conveyor" | "gallery" | "comb" => {
            moves("push", TransitionKind::Push)
        }
        "cover" => moves("cover", TransitionKind::Cover),
        "pull" => moves("uncover", TransitionKind::Uncover),
        "reveal" => moves("reveal", TransitionKind::Reveal),
        "wipe" => mask("wipe", Filter::Wipe(edge(dir)), Some(from(edge(dir)))),
        "split" | "doors" | "window" => {
            let is_new = !e.is("split");
            let upright = if is_new {
                dir != "horz"
            } else {
                e.attr("orient") == Some("vert")
            };
            // The older form names the movement. The newer ones always open.
            let inward = !is_new && inward;
            let direction = match (upright, inward) {
                (true, true) => "vertical_in",
                (true, false) => "vertical_out",
                (false, true) => "horizontal_in",
                (false, false) => "horizontal_out",
            };
            mask("split", Filter::Barn { upright, inward }, Some(direction))
        }
        "randomBar" => mask("random_bars", Filter::RandomBars { upright }, Some(lie)),
        "blinds" => mask("blinds", Filter::Blinds { upright }, Some(lie)),
        "checker" => {
            let direction = if upright { "down" } else { "across" };
            mask(
                "checkerboard",
                Filter::Checkerboard { down: upright },
                Some(direction),
            )
        }
        "circle" => mask("shape", Filter::Circle { inward: false }, Some("circle")),
        "diamond" => mask("shape", Filter::Diamond { inward: false }, Some("diamond")),
        "plus" => mask("shape", Filter::Plus { inward: false }, Some("plus")),
        "wheel" | "wheelReverse" => {
            let spokes = e
                .attr("spokes")
                .and_then(|n| n.parse().ok())
                .unwrap_or(4u8)
                .clamp(1, 8);
            let names = ["1", "2", "3", "4", "8"];
            let direction = names.into_iter().find(|n| *n == spokes.to_string());
            mask("wheel", Filter::Wheel(spokes), direction)
        }
        "wedge" => mask("wedge", Filter::Wedge, None),
        "dissolve" => mask("dissolve", Filter::Dissolve, None),
        "strips" => {
            let filter = Filter::Strips {
                right: dir.starts_with('l') || dir.is_empty(),
                bottom: dir.ends_with('u'),
            };
            mask("strips", filter, None)
        }
        "zoom" | "warp" | "flythrough" | "newsflash" => {
            let direction = if inward { "in" } else { "out" };
            (
                Some(TransitionKind::Zoom { inward }),
                "zoom".into(),
                Some(direction),
            )
        }
        "morph" => (Some(TransitionKind::Morph), "morph".into(), None),
        // Newer ones without a likeness here fade.
        other => {
            let name = e.attr("prst").unwrap_or(other).to_owned();
            (
                Some(TransitionKind::Fade {
                    through_black: false,
                }),
                name,
                None,
            )
        }
    }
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
        let is_cut = kind == Some(TransitionKind::Cut);
        let duration = e.prefixed("dur").and_then(time).unwrap_or(usual);
        Some(Self {
            kind,
            name,
            direction,
            duration: if is_cut { 0.0 } else { duration },
            on_click: e.flag("advClick").unwrap_or(true),
            after: e.attr("advTm").and_then(time),
        })
    }
}

/// The element for a kind and direction from [`TRANSITIONS`].
fn element(kind: &str, direction: &str) -> Result<Element, String> {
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
        "cut" | "dissolve" => format!("<p:{kind}/>"),
        "fade" if direction == "through_black" => r#"<p:fade thruBlk="1"/>"#.into(),
        "fade" => "<p:fade/>".into(),
        "push" | "wipe" | "cover" => format!(r#"<p:{kind} dir="{}"/>"#, way(direction)),
        "uncover" => format!(r#"<p:pull dir="{}"/>"#, way(direction)),
        "reveal" => format!(
            r#"<p14:reveal xmlns:p14="{P14}" dir="{}"/>"#,
            way(direction)
        ),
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
        "morph" => format!(r#"<p159:morph xmlns:p159="{P159}" option="byObject"/>"#),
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
}

impl<'a> NewTransition<'a> {
    pub fn read(args: &Args<'a>) -> Result<Self, String> {
        let names: Vec<&str> = TRANSITIONS.iter().map(|(name, ..)| *name).collect();
        let kind = args.choice("type", &names)?;
        let own = TRANSITIONS.iter().find(|(name, ..)| Some(*name) == kind);
        let kind = match own {
            None => {
                args.skip("direction");
                None
            }
            Some((name, _, [])) => Some((*name, "")),
            Some((name, _, directions)) => {
                let direction = args.choice("direction", directions)?;
                Some((*name, direction.unwrap_or(directions[0])))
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
        };
        if out.kind.is_none()
            && out.duration.is_none()
            && out.on_click.is_none()
            && out.after.is_none()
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
        if inner.is_none() && after.is_none() && on_click {
            return Ok(());
        }
        let is_morph = inner.as_ref().is_some_and(|e| e.is("morph"));
        let duration = duration.unwrap_or(if is_morph { 2.0 } else { 0.75 });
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
        let sound = old.as_ref().and_then(|old| old.child("sndAc")).cloned();
        let Some(inner) = inner else {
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
