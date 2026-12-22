//! What layouts and masters move on the slides that are made from them.
//!
//! Their own shapes move on every slide, and a placeholder moves the shape that fills it. For text
//! that comes in by paragraph, the paragraphs of the prompt say how each level does so.

use std::collections::HashMap;

use super::form::timing_of;
use super::{Effect, Part, Start, Step, Timeline, Trigger};
use crate::slides::deck::{Chain, Placeholder, non_visual, paragraph_text, shape_tree};
use crate::slides::draw::visible_layers;
use crate::slides::package::Package;
use crate::slides::xml::Element;

const MAX_EFFECTS: usize = 2_000;

/// The id on a slide of a shape that belongs to its layout (1) or master (2).
pub(crate) fn outer_id(layer: usize, id: &str) -> String {
    let name = if layer == 1 { "layout" } else { "master" };
    format!("{name}:{id}")
}

/// A shape on the slide that fills a placeholder.
struct Filler {
    id: String,
    /// The levels of its paragraphs from 0, or nothing for those without text.
    levels: Vec<Option<usize>>,
}

fn id_of(e: &Element) -> Option<&str> {
    non_visual(e)?.child("cNvPr")?.attr("id")
}

/// Nothing for a place that is still empty, which shows do not have.
fn filler(e: &Element) -> Option<Filler> {
    let paragraphs = e.child("txBody").into_iter().flat_map(|b| b.named("p"));
    let levels = paragraphs.map(|p| {
        let level = p.child("pPr").and_then(|e| e.attr("lvl")?.parse().ok());
        (!paragraph_text(p).is_empty()).then_some(level.unwrap_or(0))
    });
    let levels: Vec<_> = levels.collect();
    let is_empty = e.local() == "sp" && levels.iter().all(Option::is_none);
    if is_empty {
        return None;
    }
    Some(Filler {
        id: id_of(e)?.to_owned(),
        levels,
    })
}

/// How deep a paragraph can be and still come in by itself, for each shape of a layout.
fn build_levels(root: &Element) -> HashMap<&str, usize> {
    let list = timing_of(root).and_then(|timing| timing.child("bldLst"));
    let builds = list.into_iter().flat_map(|list| list.named("bldP"));
    let builds = builds.filter(|build| build.attr("build") == Some("p"));
    let levels = builds.filter_map(|build| {
        let level = build.attr("bldLvl").and_then(|l| l.parse().ok());
        Some((build.attr("spid")?, level.unwrap_or(1)))
    });
    levels.collect()
}

/// The effect that the prompt gives to a level: its own, or that of the nearest level above.
fn of_level(all: &[&Effect], level: usize) -> Option<Effect> {
    let from = |e: &Effect| match e.part {
        Part::Paragraphs(from, _) => from,
        _ => 0,
    };
    let fits = all.iter().filter(|e| from(e) <= level);
    fits.max_by_key(|e| from(e)).map(|e| (*e).clone())
}

/// The effects for the paragraphs of a shape, in the steps they come in.
fn paragraphs(all: &[&Effect], own: &Filler, levels: usize) -> Vec<Step> {
    let Some(first) = all.first() else {
        return Vec::new();
    };
    let mut out: Vec<Step> = Vec::new();
    let mut begin = first.begin;
    for (n, level) in own.levels.iter().enumerate() {
        let Some((level, effect)) = level.and_then(|l| Some((l, of_level(all, l)?))) else {
            continue;
        };
        let is_first = out.is_empty();
        let joins = !is_first && level >= levels;
        if !joins && (is_first || first.start == Start::Click) {
            out.push(Step::default());
        } else if !joins {
            // Without clicks they come one after the other.
            begin = out.last().map_or(0.0, Step::length);
        }
        if let Some(step) = out.last_mut() {
            step.effects.push(Effect {
                shape: own.id.clone(),
                part: Part::Paragraphs(n, n),
                start: if joins { Start::With } else { first.start },
                begin,
                ..effect
            });
        }
    }
    out
}

/// What one layout or master moves on the slide.
fn of_layer(chain: &Chain, layer: usize, part: &str, root: &Element, own: &Timeline) -> Timeline {
    let is_visible = layer < visible_layers(chain);
    let mut fillers = HashMap::<&str, Vec<Filler>>::new();
    let shapes = shape_tree(&chain.slide)
        .into_iter()
        .flat_map(Element::elements);
    for shape in shapes {
        let Some(place) = Placeholder::of(shape) else {
            continue;
        };
        let parents = chain.parents_in(&place).into_iter();
        for (_, parent) in parents.filter(|(own, _)| *own == part) {
            if let Some((id, own)) = id_of(parent).zip(filler(shape)) {
                fillers.entry(id).or_default().push(own);
            }
        }
    }
    let shapes = root.path(&["cSld", "spTree"]);
    let shapes = shapes.into_iter().flat_map(Element::elements);
    for shape in shapes.filter(|e| is_visible && Placeholder::of(e).is_none()) {
        if let Some(id) = id_of(shape) {
            fillers.entry(id).or_default().push(Filler {
                id: outer_id(layer, id),
                levels: Vec::new(),
            });
        }
    }

    let builds = build_levels(root);
    let mut done = Vec::new();
    let mut steps = |steps: &[Step]| -> Vec<Step> {
        let mut out = Vec::new();
        for step in steps {
            let mut now = Step::default();
            let mut later = Vec::new();
            for effect in step.effects.iter().filter(|e| e.command.is_none()) {
                for own in fillers.get(effect.shape.as_str()).into_iter().flatten() {
                    if !matches!(effect.part, Part::Paragraphs(..)) {
                        now.effects.push(Effect {
                            shape: own.id.clone(),
                            ..effect.clone()
                        });
                        continue;
                    }
                    // The levels of a text take part together, where the first of them is.
                    let name = (own.id.clone(), effect.class);
                    if done.contains(&name) {
                        continue;
                    }
                    done.push(name);
                    let is_same = |e: &&Effect| {
                        let is_part = matches!(e.part, Part::Paragraphs(..));
                        e.shape == effect.shape && e.class == effect.class && is_part
                    };
                    let all: Vec<&Effect> = steps
                        .iter()
                        .flat_map(|s| &s.effects)
                        .filter(is_same)
                        .collect();
                    let levels = builds.get(effect.shape.as_str()).copied().unwrap_or(1);
                    let mut own = paragraphs(&all, own, levels).into_iter();
                    now.effects
                        .extend(own.next().into_iter().flat_map(|s| s.effects));
                    later.extend(own);
                }
            }
            out.push(now);
            out.extend(later);
        }
        out.retain(|step| !step.effects.is_empty());
        out
    };
    let mut out = Timeline {
        steps: steps(&own.steps),
        starts_itself: own.starts_itself,
        triggers: Vec::new(),
    };
    for trigger in &own.triggers {
        let steps = steps(&trigger.steps);
        for own in fillers
            .get(trigger.cause.shape.as_str())
            .into_iter()
            .flatten()
        {
            if !steps.is_empty() {
                let mut cause = trigger.cause.clone();
                cause.shape.clone_from(&own.id);
                out.triggers.push(Trigger {
                    cause,
                    steps: steps.clone(),
                });
            }
        }
    }
    out
}

/// What the layout and the master of a slide move on it, before anything of its own.
pub(super) fn read(package: &Package, chain: &Chain) -> Timeline {
    let mut out = Timeline::default();
    let layers = [(2, &chain.master), (1, &chain.layout)];
    for (layer, parent) in layers {
        let Some((part, doc)) = parent else { continue };
        let mut own = Timeline::read(&doc.root, &chain.scheme);
        if own.is_empty() {
            continue;
        }
        super::sound::find_files(package, part, None, &mut own);
        out = out.then(of_layer(chain, layer, part, &doc.root, &own));
    }
    if out.effects().count() > MAX_EFFECTS {
        return Timeline::default();
    }
    super::spread::count(&mut out, &chain.slide.root);
    out
}

impl Timeline {
    /// This one, and another after it.
    #[must_use]
    pub(crate) fn then(mut self, next: Self) -> Self {
        let mut steps = next.steps.into_iter();
        match self.steps.last_mut() {
            None => self.starts_itself = next.starts_itself,
            // What starts by itself follows the last of what came before.
            Some(last) if next.starts_itself => {
                let end = last.length();
                let own = steps.next().into_iter().flat_map(|step| step.effects);
                last.effects.extend(own.map(|e| Effect {
                    begin: e.begin + end,
                    ..e
                }));
            }
            Some(_) => {}
        }
        self.steps.extend(steps);
        self.triggers.extend(next.triggers);
        self
    }
}
