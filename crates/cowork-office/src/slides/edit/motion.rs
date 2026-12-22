//! Animations and transitions.

use serde_json::{Value, json};

use super::clip::{Brought, Origin};
use super::{Args, Editor, Named, element_of, shape_paths};
use crate::slides::motion::form::timing_of;
use crate::slides::motion::presets::Wish;
use crate::slides::motion::transition::{NewTransition, find as find_transition};
use crate::slides::motion::write::{
    Entry, clear, entries, new_effect, next_group, put_entries, sequence, set_bounce, set_repeat,
    set_spread, stretch,
};
use crate::slides::motion::{Cause, Class, Effect, EffectKind, Part, Row, Start, Timeline, Unit};
use crate::slides::xml::Element;

/// One line of the animation list, with where its effects are in their sequence.
struct Place {
    trigger: Option<Cause>,
    from: usize,
    count: usize,
}

/// What an edit says about when an effect runs.
#[derive(Default)]
struct Timing {
    start: Option<Start>,
    delay: Option<f32>,
    duration: Option<f32>,
    repeat: Option<Repeat>,
}

#[derive(Clone, Copy)]
pub(crate) enum Repeat {
    Times(f32),
    UntilClick,
    UntilEnd,
}

impl Timing {
    fn read(args: &Args<'_>) -> Result<Self, String> {
        let names = Start::ALL.map(Start::name);
        let start = args.choice("start", &names)?;
        let (delay, duration) = (args.size("delay")?, args.size("duration")?);
        for (name, value) in [("delay", delay), ("duration", duration)] {
            if value.is_some_and(|v| v > 3600.0) {
                return Err(format!("'{name}' is in seconds and can be at most 3600."));
            }
        }
        let repeat = match args.get("repeat") {
            None => None,
            Some(Value::String(text)) if text == "until_click" => Some(Repeat::UntilClick),
            Some(Value::String(text)) if text == "until_end" => Some(Repeat::UntilEnd),
            Some(value) => {
                let times = value.as_f64().filter(|n| (0.5..=1000.0).contains(n));
                let times = times.ok_or(
                    "'repeat' must be a number from 0.5 to 1000, \"until_click\", or \"until_end\".",
                )?;
                Some(Repeat::Times(times as f32))
            }
        };
        Ok(Self {
            start: Start::ALL.into_iter().find(|s| Some(s.name()) == start),
            delay,
            duration,
            repeat,
        })
    }

    fn write(&self, entries: &mut [Entry], old: f32) {
        // Paragraphs follow the first one as a click, together, or in turn.
        if let Some(start) = self.start {
            let mut is_joined = false;
            for (i, entry) in entries.iter_mut().enumerate() {
                entry.start = if i > 0 && is_joined {
                    Start::With
                } else {
                    start
                };
                is_joined = i == 0 && entry.is_body();
            }
        }
        for entry in entries {
            if let Some(delay) = self.delay {
                entry.delay = delay;
            }
            if let Some(duration) = self.duration {
                stretch(&mut entry.node, old, duration.max(0.001));
                if old > 0.0 {
                    entry.length *= duration / old;
                }
            }
            if let Some(repeat) = self.repeat {
                set_repeat(entry, repeat);
            }
        }
    }
}

/// How words, letters, and the end of a movement are timed. What is `None` stays.
struct Detail {
    /// `Some(None)` moves the text as one.
    spread: Option<Option<(Unit, f32)>>,
    /// The share of the time that it swings.
    bounce: Option<f32>,
}

impl Detail {
    /// `old` is how the effect was, and `kind` and `seconds` how it will be.
    fn read(
        args: &Args<'_>,
        old: Option<&Row<'_>>,
        kind: Option<EffectKind>,
        seconds: f32,
    ) -> Result<Self, String> {
        let units = Unit::ALL.map(Unit::name);
        let unit = args.choice("text_by", &["whole", units[0], units[1]])?;
        let delay = args.size("text_delay")?;
        if delay.is_some_and(|share| share > 100.0) {
            return Err("'text_delay' is in percent and can be at most 100.".into());
        }
        let was = old.and_then(|row| {
            let own = row.spread()?;
            let length = row.first().pace.duration;
            Some((own.unit, if length > 0.0 { own.gap / length } else { 0.1 }))
        });
        // An effect that is new here goes through the text in its own way.
        let old_kind = old.and_then(Row::kind).map(|(kind, _)| kind.name);
        let usual = kind.filter(|kind| Some(kind.name) != old_kind);
        let usual = usual.and_then(EffectKind::spread);
        let chosen = Unit::ALL.into_iter().find(|u| Some(u.name()) == unit);
        let spread = match (unit, delay) {
            (None, None) => usual.map(Some),
            (Some("whole"), _) => Some(None),
            _ => {
                let was = was.or(usual);
                let unit = chosen.or(was.map(|(unit, _)| unit));
                let unit = unit.ok_or("Give 'text_by', word or letter, with 'text_delay'.")?;
                let share = delay.map(|share| share / 100.0);
                let share = share.or(was.map(|(_, share)| share)).unwrap_or(0.1);
                Some(Some((unit, share)))
            }
        };
        let can_bounce = kind.is_some_and(EffectKind::can_bounce);
        let bounce = match args.size("bounce_end")? {
            Some(own) if own > 0.0 && !can_bounce => {
                return Err("'bounce_end' is only for fly, spin, grow_shrink, and paths.".into());
            }
            Some(own) if own > seconds => {
                return Err("'bounce_end' can't take longer than the animation.".into());
            }
            Some(own) => Some((own / seconds.max(0.001)).min(0.95)),
            None => {
                let was = old.map(|row| row.first().bounce);
                was.filter(|share| *share > 0.0 && can_bounce)
            }
        };
        Ok(Self { spread, bounce })
    }

    fn write(&self, entries: &mut [Entry]) {
        for entry in entries {
            if let Some(spread) = self.spread {
                set_spread(entry, spread);
            }
            if let Some(share) = self.bounce {
                set_bounce(entry, share);
            }
        }
    }
}

/// The fields that say which effect it is. `old` is what it was before.
fn read_wish(args: &Args<'_>, old: Option<Wish>) -> Result<Wish, String> {
    let classes = Class::CHOICES.map(Class::name);
    let class = args.choice("kind", &classes)?;
    let class = Class::CHOICES.into_iter().find(|c| Some(c.name()) == class);
    let name = args.text("effect")?;
    let mut wish = match (name, old) {
        (Some(name), old) => {
            // Without a kind, a new effect comes in or leaves as the old one did.
            let was = old.as_ref().map(|w| w.class);
            let kind = class
                .or(was)
                .and_then(|class| EffectKind::find(name, Some(class)))
                .or_else(|| EffectKind::find(name, class));
            let kind = kind.ok_or_else(|| unknown_effect(name, class))?;
            let class = class.or(was.filter(|c| *c == Class::Exit && kind.leaves));
            Wish::new(kind, class.unwrap_or(kind.class))
        }
        (None, Some(mut old)) => {
            if let Some(class) = class.filter(|c| *c != old.class) {
                let kind = EffectKind::find(old.kind.name, Some(class));
                old.kind = kind.ok_or_else(|| unknown_effect(old.kind.name, Some(class)))?;
                old.class = class;
            }
            old
        }
        (None, None) => return Err("'effect' is required, such as fade or fly.".into()),
    };
    if let Some(direction) = args.text("direction")? {
        let mut own = wish.kind.directions.iter().map(|(name, _)| *name);
        wish.direction = own.find(|name| *name == direction).ok_or_else(|| {
            let known: Vec<&str> = wish.kind.directions.iter().map(|(name, _)| *name).collect();
            match known.as_slice() {
                [""] => format!("The effect {} has no direction.", wish.kind.name),
                known => format!("'direction' must be one of: {}.", known.join(", ")),
            }
        })?;
    }
    if let Some(color) = args.color("color")? {
        wish.color = Some(color);
    }
    // Each of these fits one effect, and the message for another says which.
    for (field, effect, range) in [
        ("size", "grow_shrink", 0.0..=1000.0),
        ("degrees", "spin", 0.0..=3600.0),
        ("transparency", "transparency", 0.0..=100.0),
    ] {
        if let Some(amount) = args.size(field)? {
            if wish.kind.name != effect {
                return Err(format!("'{field}' is only for the effect {effect}."));
            }
            if !range.contains(&amount) {
                return Err(format!("'{field}' must be from 0 to {}.", range.end()));
            }
            wish.amount = Some(amount);
        }
    }
    if let Some(path) = args.text("path")? {
        if wish.kind.name != "custom_path" {
            return Err("'path' is only for the effect custom_path.".into());
        }
        wish.path = Some(crate::slides::motion::clean_path(path).ok_or(
            "'path' must be written like 'M 0 0 L 0.25 0.1 C 0.3 0.1 0.4 0.2 0.5 0', in shares of the slide from where the shape is.",
        )?);
    }
    Ok(wish)
}

fn unknown_effect(name: &str, class: Option<Class>) -> String {
    let fits = |kind: &&EffectKind| match class {
        Some(Class::Exit) => kind.leaves,
        Some(class) => kind.class == class,
        None => true,
    };
    let known: Vec<&str> = crate::slides::motion::EFFECTS
        .iter()
        .filter(fits)
        .map(|k| k.name)
        .collect();
    format!(
        "There is no such effect '{name}' of this kind. Use one of: {}.",
        known.join(", ")
    )
}

impl Editor<'_> {
    pub(super) fn timeline(&self, part: &str) -> Result<Timeline, String> {
        let chain = self.deck.chain(part)?;
        Ok(Timeline::read(&chain.slide.root, &chain.scheme))
    }

    /// The effects of a sequence as a flat list.
    pub(super) fn entries(
        &self,
        part: &str,
        timeline: &Timeline,
        trigger: Option<&Cause>,
    ) -> Result<Vec<Entry>, String> {
        let doc = self.deck.package.xml(part)?;
        match sequence(&doc.root, trigger) {
            Some(own) => entries(own, &effects_of(timeline, trigger)),
            None => Ok(Vec::new()),
        }
    }

    fn animation(&self, args: &Args<'_>, timeline: &Timeline) -> Result<(usize, Place), String> {
        let number = args
            .count("animation")?
            .ok_or("'animation' is required: a number from the list in slides_read.")?;
        let mut places = places(timeline);
        let count = places.len();
        if number == 0 || number > count {
            return Err(match count {
                0 => "This slide has no animations.".into(),
                _ => format!("There is no animation {number}. The slide has {count}."),
            });
        }
        Ok((number, places.swap_remove(number - 1)))
    }

    /// The parts of a shape that an effect moves: all of it, or its paragraphs in turn.
    fn parts(&self, part: &str, id: &str, by_paragraph: bool) -> Result<Vec<Part>, String> {
        if !by_paragraph {
            return Ok(vec![Part::Whole]);
        }
        let shape = self.peek(part, id)?;
        let body = shape.child("txBody").filter(|_| shape.is("sp"));
        let paragraphs = body.into_iter().flat_map(|b| b.named("p")).enumerate();
        let full = paragraphs.filter(|(_, p)| !p.text().trim().is_empty());
        let mut parts: Vec<Part> = full.map(|(i, _)| Part::Paragraphs(i, i)).collect();
        if parts.is_empty() {
            return Err("This shape has no paragraphs. Leave out 'by_paragraph'.".into());
        }
        if self.drawn(part, id)?.kind != "text" {
            parts.insert(0, Part::Body);
        }
        Ok(parts)
    }

    /// New effects for a shape, all starting as the first does.
    fn effects(
        &self,
        part: &str,
        id: &str,
        wish: &Wish,
        parts: &[Part],
        group: Option<u32>,
    ) -> Result<Vec<Entry>, String> {
        // Only shapes that can have text are listed with their groups.
        let group = if self.peek(part, id)?.is("sp") {
            let doc = self.deck.package.xml(part)?;
            Some(group.unwrap_or_else(|| next_group(&doc.root, id)))
        } else {
            None
        };
        let mut out = Vec::new();
        for own in parts {
            out.push(Entry {
                start: Start::Click,
                delay: 0.0,
                length: wish.seconds,
                node: new_effect(wish, id, *own, group)?,
            });
        }
        Ok(out)
    }

    /// A shape that can be animated: groups move as a whole.
    fn animated(&self, args: &Args<'_>) -> Result<(String, String), String> {
        let (part, id) = self.shape(args)?;
        if let Some(group) = self.drawn(&part, &id)?.parent {
            return Err(format!(
                "This shape is in the group '{group}'. Animate the group instead."
            ));
        }
        if id.contains('#') {
            return Err("Two shapes on this slide share a number. Move or format this one first, and use the new id.".into());
        }
        Ok((part, id))
    }

    pub(super) fn add_animation(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (part, id) = self.animated(args)?;
        let mut wish = read_wish(args, None)?;
        let mut timing = Timing::read(args)?;
        if let Some(seconds) = timing.duration.take() {
            wish.seconds = seconds.max(0.001);
        }
        timing.start.get_or_insert(Start::Click);
        let parts = self.parts(&part, &id, args.flag("by_paragraph")? == Some(true))?;
        let trigger = self.cause(args, &part, None)?;
        let mut new = self.effects(&part, &id, &wish, &parts, None)?;
        timing.write(&mut new, wish.seconds);
        Detail::read(args, None, Some(wish.kind), wish.seconds)?.write(&mut new);
        self.give_sound(args, &part, &mut new)?;
        let timeline = self.timeline(&part)?;
        let mut list = self.entries(&part, &timeline, trigger.as_ref())?;
        let at = match args.count("position")? {
            None => list.len(),
            Some(position) => row_start(&timeline, trigger.as_ref(), position, list.len())?,
        };
        list.splice(at..at, new);
        put_entries(self.root(&part)?, trigger.as_ref(), list)?;
        self.settle(&part, trigger.as_ref())?;
        self.remember(args, Named::Shape(part.clone(), id.clone()))?;
        self.told(&part, trigger.as_ref(), at)
    }

    /// Writes the waits again, once it is known how long repeats, words, and letters take.
    fn settle(&mut self, part: &str, trigger: Option<&Cause>) -> Result<(), String> {
        let timeline = self.timeline(part)?;
        let list = self.entries(part, &timeline, trigger)?;
        put_entries(self.root(part)?, trigger, list)
    }

    /// What starts an animation when it is not the next click. `old` is what did before.
    fn cause(
        &self,
        args: &Args<'_>,
        part: &str,
        old: Option<&Cause>,
    ) -> Result<Option<Cause>, String> {
        let bookmark = args.text("bookmark")?;
        let shape = match (args.get("trigger"), bookmark, old) {
            (None, None, old) => return Ok(old.cloned()),
            (Some(value), None, _) if value == "none" => return Ok(None),
            (Some(value), ..) => self.shape_at(args, value)?.1,
            (None, Some(_), Some(old)) => old.shape.clone(),
            (None, Some(_), None) => {
                return Err("Give the video or sound that has the bookmark in 'trigger'.".into());
            }
        };
        if let Some(name) = bookmark {
            let media = self.media_of(part, &shape)?;
            if !media.bookmarks.iter().any(|own| own.name == name) {
                return Err(format!(
                    "This video or sound has no bookmark '{name}'. Set its bookmarks with set_media first."
                ));
            }
        }
        Ok(Some(Cause {
            shape,
            bookmark: bookmark.map(str::to_owned),
        }))
    }

    pub(super) fn change_animation(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let part = self.slide(args)?.1.part;
        let old = self.timing(&part)?;
        let out = self.change_one(args, &part)?;
        self.drop_sounds(&part, old)?;
        Ok(out)
    }

    fn timing(&self, part: &str) -> Result<Option<Element>, String> {
        let doc = self.deck.package.xml(part)?;
        Ok(timing_of(&doc.root).cloned())
    }

    /// Takes the files of sounds out that no animation plays any more.
    fn drop_sounds(&mut self, part: &str, old: Option<Element>) -> Result<(), String> {
        old.map_or(Ok(()), |old| self.drop_links(part, &old))
    }

    fn change_one(&mut self, args: &Args<'_>, part: &str) -> Result<Value, String> {
        let timeline = self.timeline(part)?;
        let (number, place) = self.animation(args, &timeline)?;
        let trigger = place.trigger.as_ref();
        let mut list = self.entries(part, &timeline, trigger)?;
        let mut new_kind = None;
        let effects = effects_of(&timeline, trigger);
        let mut range = place.from..place.from + place.count;
        let first = effects[place.from];
        let mut timing = Timing::read(args)?;
        let mut seconds = timing.duration.unwrap_or(first.pace.duration);
        let by_paragraph = args.flag("by_paragraph")?;
        let changes_effect = [
            "effect",
            "kind",
            "direction",
            "color",
            "size",
            "degrees",
            "transparency",
            "path",
        ];
        if by_paragraph.is_some() || changes_effect.iter().any(|name| args.get(name).is_some()) {
            if first.class == Class::Media {
                return Err("This step plays a video or sound. Change it with set_media.".into());
            }
            let old = Wish::of(first, &list[place.from].node);
            if old.is_none() && args.get("effect").is_none() {
                return Err(
                    "This effect can't be changed here. Give 'effect' to replace it.".into(),
                );
            }
            let mut wish = read_wish(args, old.clone())?;
            // Another effect has another usual length, unless the old one was set on purpose.
            let same = |old: &Wish| old.kind == wish.kind || old.seconds != old.kind.duration;
            if let Some(old) = old.filter(same) {
                wish.seconds = old.seconds;
            }
            if let Some(seconds) = timing.duration.take() {
                wish.seconds = seconds.max(0.001);
            }
            (new_kind, seconds) = (Some(wish.kind), wish.seconds);
            let was_split = first.part != Part::Whole;
            let parts = match by_paragraph {
                Some(split) => self.parts(part, &first.shape, split)?,
                None => effects[range.clone()].iter().map(|e| e.part).collect(),
            };
            let group = list[place.from].group();
            let mut new = self.effects(part, &first.shape, &wish, &parts, group)?;
            for (i, entry) in new.iter_mut().enumerate() {
                let old = &list[range.start + i.min(place.count - 1)];
                (entry.start, entry.delay) = (old.start, old.delay);
                entry.keep_timing(old);
            }
            if by_paragraph.is_some_and(|split| split != was_split) {
                timing.start.get_or_insert(first.start);
            }
            list.splice(range.clone(), new);
            range.end = range.start + parts.len();
            timing.write(&mut list[range.clone()], wish.seconds);
        } else {
            timing.write(&mut list[range.clone()], first.pace.duration);
        }
        let rows = timeline.rows();
        let row = rows.get(number - 1);
        let kind = Wish::of(first, &list[range.start].node).map(|wish| wish.kind);
        Detail::read(args, row, new_kind.or(kind), seconds)?.write(&mut list[range.clone()]);
        self.give_sound(args, part, &mut list[range.clone()])?;
        let other = self.cause(args, part, trigger)?;
        if other == place.trigger {
            put_entries(self.root(part)?, trigger, list)?;
            self.settle(part, trigger)?;
            return self.told(part, trigger, place.from);
        }
        // It goes to the end of what the other click starts.
        let own: Vec<Entry> = list.drain(range).collect();
        put_entries(self.root(part)?, trigger, list)?;
        let timeline = self.timeline(part)?;
        let mut list = self.entries(part, &timeline, other.as_ref())?;
        let at = list.len();
        list.extend(own);
        put_entries(self.root(part)?, other.as_ref(), list)?;
        self.settle(part, other.as_ref())?;
        self.told(part, other.as_ref(), at)
    }

    /// Sets or takes away the sound of new or changed effects.
    fn give_sound(
        &mut self,
        args: &Args<'_>,
        part: &str,
        entries: &mut [Entry],
    ) -> Result<(), String> {
        let Some(own) = self.wanted_sound(args, part)? else {
            return Ok(());
        };
        for entry in entries {
            own.set_for_effect(&mut entry.node)?;
        }
        Ok(())
    }

    pub(super) fn move_animation(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let part = self.slide(args)?.1.part;
        let timeline = self.timeline(&part)?;
        let (_, place) = self.animation(args, &timeline)?;
        let to = args.count("position")?.ok_or("'position' is required.")?;
        let trigger = place.trigger.as_ref();
        let mut list = self.entries(&part, &timeline, trigger)?;
        // The place counts without the effect itself.
        let own: Vec<Entry> = list.drain(place.from..place.from + place.count).collect();
        let others: Vec<Place> = places(&timeline)
            .into_iter()
            .enumerate()
            .filter(|(_, p)| p.trigger != place.trigger || p.from != place.from)
            .map(|(_, p)| p)
            .collect();
        let first = others
            .iter()
            .position(|p| p.trigger == place.trigger)
            .unwrap_or(0);
        let count = others.iter().filter(|p| p.trigger == place.trigger).count();
        let index = to
            .checked_sub(1)
            .and_then(|to| to.checked_sub(first))
            .filter(|i| *i <= count);
        let index = index.ok_or_else(|| {
            format!(
                "This animation can move to positions {} to {}.",
                first + 1,
                first + count + 1
            )
        })?;
        let mut sizes = others
            .iter()
            .filter(|p| p.trigger == place.trigger)
            .map(|p| p.count);
        let at: usize = sizes.by_ref().take(index).sum();
        list.splice(at..at, own);
        put_entries(self.root(&part)?, trigger, list)?;
        self.told(&part, trigger, at)
    }

    pub(super) fn remove_animation(&mut self, args: &Args<'_>) -> Result<Value, String> {
        if args.flag("all")? == Some(true) {
            let slides = match args.get("slide") {
                Some(_) => vec![self.slide(args)?.1],
                None => self.deck.slides()?,
            };
            for slide in &slides {
                let old = self.timing(&slide.part)?;
                clear(self.root(&slide.part)?);
                self.drop_sounds(&slide.part, old)?;
            }
            return Ok(json!({ "slides": slides.len() }));
        }
        let part = self.slide(args)?.1.part;
        let timeline = self.timeline(&part)?;
        let gone: Vec<Place> = match args.get("shape") {
            Some(value) => {
                let (_, id) = self.shape_at(args, value)?;
                let rows = timeline.rows();
                let own = places(&timeline).into_iter().zip(rows);
                own.filter(|(_, row)| {
                    row.effects[0].shape == id && row.effects[0].class != Class::Media
                })
                .map(|(place, _)| place)
                .collect()
            }
            None => vec![self.animation(args, &timeline)?.1],
        };
        if gone.is_empty() {
            return Err("This shape has no animations.".into());
        }
        let old = self.timing(&part)?;
        // From the last to the first, so that the others keep their places.
        for place in gone.iter().rev() {
            let timeline = self.timeline(&part)?;
            let trigger = place.trigger.as_ref();
            let mut list = self.entries(&part, &timeline, trigger)?;
            list.drain(place.from..place.from + place.count);
            put_entries(self.root(&part)?, trigger, list)?;
        }
        self.drop_sounds(&part, old)?;
        Ok(json!({ "slide": self.slide_id(&part), "removed": gone.len() }))
    }

    /// Says which number the animation at a place of a sequence has now.
    fn told(&self, part: &str, trigger: Option<&Cause>, at: usize) -> Result<Value, String> {
        let timeline = self.timeline(part)?;
        let own =
            |p: &Place| p.trigger.as_ref() == trigger && (p.from..p.from + p.count).contains(&at);
        let number = places(&timeline).iter().position(own).map(|i| i + 1);
        let shape = effects_of(&timeline, trigger)
            .get(at)
            .map(|e| e.shape.clone());
        Ok(json!({ "slide": self.slide_id(part), "animation": number, "shape": shape }))
    }

    pub(super) fn set_transition(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let slides = self.slides(args)?;
        let mut new = NewTransition::read(args)?;
        for slide in &slides {
            let sound = self.wanted_sound(args, &slide.part)?;
            new.sound = sound.map(|own| own.for_transition()).transpose()?;
            let old = find_transition(self.root(&slide.part)?).cloned();
            new.write(self.root(&slide.part)?)?;
            if let Some(old) = old {
                self.drop_links(&slide.part, &old)?;
            }
        }
        Ok(json!({ "slides": slides.len() }))
    }

    /// Takes the animations and media settings of copied shapes along. `numbers` leads from the
    /// old numbers of the shapes to the new ones.
    pub(super) fn bring_motion(
        &mut self,
        from: &crate::slides::Deck,
        source: &str,
        part: &str,
        numbers: &std::collections::HashMap<String, String>,
    ) -> Result<(), String> {
        let chain = from.chain(source)?;
        let slide = &chain.slide.root;
        if timing_of(slide).is_none() {
            return Ok(());
        }
        let timeline = Timeline::read(slide, &chain.scheme);
        let origin = Origin {
            deck: from,
            part: source,
        };
        let mut brought = Brought::default();
        let mut triggers = vec![None];
        triggers.extend(timeline.triggers.iter().map(|t| Some(&t.cause)));
        for trigger in triggers {
            let own_trigger = match trigger.map(|t| (numbers.get(&t.shape), &t.bookmark)) {
                // A shape that did not come along starts nothing.
                Some((None, _)) => continue,
                Some((Some(new), bookmark)) => Some(Cause {
                    shape: new.clone(),
                    bookmark: bookmark.clone(),
                }),
                None => None,
            };
            let own_trigger = own_trigger.as_ref();
            // A list in an unusual form stays behind, and the shapes come without it.
            let effects = effects_of(&timeline, trigger);
            let Some(Ok(list)) = sequence(slide, trigger).map(|own| entries(own, &effects)) else {
                continue;
            };
            let own = list
                .into_iter()
                .zip(effects)
                .filter(|(_, e)| numbers.contains_key(&e.shape));
            let mut new: Vec<Entry> = own.map(|(entry, _)| entry).collect();
            if new.is_empty() {
                continue;
            }
            for entry in &mut new {
                rename_targets(&mut entry.node, numbers);
                self.bring_links(&origin, part, &mut entry.node, &mut brought)?;
            }
            let now = self.timeline(part)?;
            let Ok(mut all) = self.entries(part, &now, own_trigger) else {
                continue;
            };
            all.extend(new);
            put_entries(self.root(part)?, own_trigger, all)?;
        }
        crate::slides::motion::media::bring_nodes(slide, self.root(part)?, numbers)
    }

    /// Keeps the animations of paragraphs in step with the text after an edit.
    pub(super) fn follow_text(&mut self, part: &str, id: &str) -> Result<(), String> {
        let count_in = |deck: &crate::slides::Deck| -> Option<Vec<bool>> {
            let doc = deck.package.xml(part).ok()?;
            let (_, path) = shape_paths(&doc).into_iter().find(|(own, _)| own == id)?;
            let body = element_of(&doc, &path)?.child("txBody")?;
            Some(
                body.named("p")
                    .map(|p| !p.text().trim().is_empty())
                    .collect(),
            )
        };
        let timeline = self.timeline(part)?;
        let is_split = |e: &Effect| e.shape == id && matches!(e.part, Part::Paragraphs(..));
        if !timeline.effects().any(is_split) {
            return Ok(());
        }
        let (Some(old), Some(new)) = (count_in(&self.first), count_in(&self.deck)) else {
            return Ok(());
        };
        if old == new {
            return Ok(());
        }
        let mut list = self.entries(part, &timeline, None)?;
        let effects = effects_of(&timeline, None);
        for place in places(&timeline)
            .into_iter()
            .rev()
            .filter(|p| p.trigger.is_none())
        {
            let own = &effects[place.from..place.from + place.count];
            if !own.iter().any(|e| is_split(e)) {
                continue;
            }
            // Only when every paragraph moved do new ones move too.
            let moved = |n: usize| {
                own.iter()
                    .any(|e| matches!(e.part, Part::Paragraphs(a, b) if (a..=b).contains(&n)))
            };
            let is_all = old.iter().enumerate().all(|(n, full)| !full || moved(n));
            let Some(sample) = own.iter().rposition(|e| is_split(e)) else {
                continue;
            };
            let sample = list[place.from + sample].clone();
            let mut row: Vec<Entry> = Vec::new();
            for (i, effect) in own.iter().enumerate() {
                let stays = match effect.part {
                    Part::Paragraphs(from, _) => new.get(from).copied().unwrap_or(false),
                    _ => true,
                };
                if stays {
                    row.push(list[place.from + i].clone());
                }
            }
            if is_all {
                for (n, _) in new
                    .iter()
                    .enumerate()
                    .filter(|(n, full)| **full && !moved(*n))
                {
                    let mut entry = sample.clone();
                    point_at_paragraph(&mut entry.node, n);
                    let before = |e: &Entry| e.paragraph().is_none_or(|own| own < n);
                    let at = row.iter().position(|e| !before(e)).unwrap_or(row.len());
                    row.insert(at, entry);
                }
            }
            list.splice(place.from..place.from + place.count, row);
        }
        put_entries(self.root(part)?, None, list)
    }
}

fn rename_targets(e: &mut Element, numbers: &std::collections::HashMap<String, String>) {
    e.walk_mut(&mut |e| {
        if e.is("spTgt")
            && let Some(new) = e.attr("spid").and_then(|id| numbers.get(id))
        {
            e.set("spid", new.clone());
        }
    });
}

fn point_at_paragraph(e: &mut Element, n: usize) {
    e.walk_mut(&mut |e| {
        if e.is("pRg") {
            e.set("st", n.to_string());
            e.set("end", n.to_string());
        }
    });
}

/// The effects of a sequence in one list.
pub(super) fn effects_of<'a>(timeline: &'a Timeline, trigger: Option<&Cause>) -> Vec<&'a Effect> {
    let steps = match trigger {
        None => &timeline.steps,
        Some(cause) => match timeline.triggers.iter().find(|t| t.cause == *cause) {
            Some(own) => &own.steps,
            None => return Vec::new(),
        },
    };
    steps.iter().flat_map(|step| &step.effects).collect()
}

fn places(timeline: &Timeline) -> Vec<Place> {
    let mut out: Vec<Place> = Vec::new();
    for Row { effects, trigger } in timeline.rows() {
        let from = match out.last() {
            Some(last) if last.trigger.as_ref() == trigger => last.from + last.count,
            _ => 0,
        };
        out.push(Place {
            trigger: trigger.cloned(),
            from,
            count: effects.len(),
        });
    }
    out
}

/// Where in a sequence a new line has to go to get a number in the whole list.
fn row_start(
    timeline: &Timeline,
    trigger: Option<&Cause>,
    position: usize,
    end: usize,
) -> Result<usize, String> {
    let places = places(timeline);
    if position == 0 || position > places.len() + 1 {
        return Err(format!(
            "'position' must be from 1 to {}.",
            places.len() + 1
        ));
    }
    let own = places
        .get(position - 1)
        .filter(|p| p.trigger.as_ref() == trigger);
    Ok(own.map_or(end, |p| p.from))
}
