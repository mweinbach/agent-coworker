//! Animations, transitions, and how video and sound play: a panel beside the slide.
mod menus;
mod panel;
mod rehearsal;

use cowork_office::render::Color;
use cowork_office::slides::{Class, Files, Media, MediaFile, Row, Sound, Transition};
use rune_kit::NumberFieldState;
use serde_json::{Value, json};

pub(super) use self::menus::{Choice, rows};
pub(super) use self::panel::{beside, toggle};
pub(super) use self::rehearsal::{Rehearsal, stage, stop, tick};
use super::show::Moves;
use super::worker::Cover;
use super::{DeckEditor, Reach};

/// The numbers of the panel that can be typed.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Field {
    Transition,
    Advance,
    Duration,
    Delay,
    Amount,
    TextDelay,
    Bounce,
    TrimStart,
    TrimEnd,
    FadeIn,
    FadeOut,
}

impl Field {
    const COUNT: usize = Self::FadeOut as usize + 1;
}

/// What has the sound that is chosen.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum SoundOf {
    Transition,
    Animation,
}

/// The panel. It keeps its place while other slides are looked at.
#[derive(Default)]
pub(super) struct Panel {
    pub is_open: bool,
    /// There is no room beside the slide, so the panel goes below it.
    is_narrow: bool,
    /// The animation that was chosen, counted from 1.
    picked: Option<usize>,
    fields: [NumberFieldState; Field::COUNT],
    /// The volume while its slider moves.
    volume: Option<f32>,
}

/// How a transition is asked for. Without one, only a click goes on.
fn transition_fields(own: Option<&Transition>) -> Value {
    let Some(own) = own else {
        return json!({ "type": "none", "advance_on_click": true, "advance_by_itself": false });
    };
    let mut out = json!({ "type": own.name, "advance_on_click": own.on_click });
    if own.kind.is_some() {
        out["duration"] = own.duration.into();
    }
    if let Some(direction) = own.direction {
        out["direction"] = direction.into();
    }
    match own.after {
        Some(after) => out["advance_after_seconds"] = after.into(),
        None => out["advance_by_itself"] = false.into(),
    }
    out
}

/// Whether a line belongs in the list. That a video or sound plays when it is clicked goes
/// without saying, and its own settings say how it starts.
fn is_listed(own: &Row<'_>) -> bool {
    let first = own.first();
    first.class != Class::Media || !own.trigger.is_some_and(|t| t.is_click_on(&first.shape))
}

impl DeckEditor {
    /// The animations of the open slide. Their numbers count from 1.
    fn animations(&self) -> Vec<Row<'_>> {
        let own = self.motion.as_ref();
        own.map_or_else(Vec::new, |m| m.motion.timeline.rows())
    }

    fn transition(&self) -> Option<&Transition> {
        self.motion.as_ref()?.motion.transition.as_ref()
    }

    /// The animation whose settings are shown: the chosen one, or the first of the chosen shape.
    pub(super) fn picked_animation(&self) -> Option<usize> {
        let rows = self.animations();
        let [shape] = self.selected.as_slice() else {
            return None;
        };
        let is_own = |n: &usize| {
            let row = n.checked_sub(1).and_then(|i| rows.get(i));
            row.is_some_and(|row| row.first().shape == *shape && is_listed(row))
        };
        let picked = self.panel.picked.filter(is_own);
        picked.or_else(|| (1..=rows.len()).find(is_own))
    }

    /// The color that the chosen animation changes to.
    pub(super) fn effect_color(&self) -> Option<Color> {
        let rows = self.animations();
        rows.get(self.picked_animation()? - 1)?.first().color()
    }

    /// The video or sound that is chosen on the slide.
    fn chosen_media(&self) -> Option<&Media> {
        let [shape] = self.selected.as_slice() else {
            return None;
        };
        let media = &self.motion.as_ref()?.motion.media;
        media.iter().find(|m| m.shape == *shape)
    }

    fn pick_animation(&mut self, number: usize) {
        let rows = self.animations();
        let Some(row) = number.checked_sub(1).and_then(|i| rows.get(i)) else {
            return;
        };
        let shape = row.first().shape.clone();
        if self.finish_editing() {
            self.selected = vec![shape];
            self.panel.picked = Some(number);
        }
    }

    /// Runs one operation on animations of the slide. Shows what it did when `plays` is set.
    fn animate(&mut self, operations: Vec<Value>, plays: bool) {
        if !self.finish_editing() {
            return;
        }
        let Some(done) = self.edit(Reach::Slide, operations) else {
            return;
        };
        let number = done.first().and_then(|d| d["animation"].as_u64());
        self.panel.picked = number.map(|n| n as usize);
        if let Some(number) = self.panel.picked.filter(|_| plays) {
            self.rehearse(Moves::Animation(number));
        }
    }

    /// Gives every selected shape an effect. They all move at the same click.
    pub(super) fn add_animation(&mut self, effect: &str, kind: &str, needs_color: bool) {
        let shapes = self.selected.iter().enumerate();
        let operations = shapes.map(|(i, shape)| {
            let start = if i == 0 { "on_click" } else { "with_previous" };
            let mut op = json!({
                "op": "add_animation", "slide": self.slide, "shape": shape, "effect": effect,
                "kind": kind, "start": start
            });
            if needs_color {
                op["color"] = "accent2".into();
            }
            op
        });
        self.animate(operations.collect(), true);
    }

    /// Changes the chosen animation.
    fn change_animation(&mut self, fields: Value, plays: bool) {
        if let Some(number) = self.picked_animation() {
            self.change_animation_at(number, fields, plays);
        }
    }

    pub(super) fn change_effect_color(&mut self, color: &str) {
        self.change_animation(json!({ "color": color }), true);
    }

    fn change_animation_at(&mut self, number: usize, mut op: Value, plays: bool) {
        op["op"] = "change_animation".into();
        op["slide"] = self.slide.clone().into();
        op["animation"] = number.into();
        self.animate(vec![op], plays);
    }

    /// Moves an animation before the one above it, or after the one below it.
    fn shift_animation(&mut self, number: usize, up: bool) {
        let position = if up { number - 1 } else { number + 1 };
        let op = json!({
            "op": "move_animation", "slide": self.slide, "animation": number, "position": position
        });
        self.animate(vec![op], false);
    }

    /// Whether [`Self::shift_animation`] has somewhere to go. What a click on a shape starts stays
    /// apart from the rest.
    fn can_shift(&self, number: usize, up: bool) -> bool {
        let rows = self.animations();
        let at = number - 1;
        let other = if up { at.checked_sub(1) } else { Some(at + 1) };
        let other = other.and_then(|i| rows.get(i));
        other.is_some_and(|row| row.trigger == rows[at].trigger)
    }

    fn remove_animation(&mut self, number: usize) {
        let op = json!({ "op": "remove_animation", "slide": self.slide, "animation": number });
        self.animate(vec![op], false);
    }

    /// Changes how the chosen slides come on screen.
    fn change_transition(&mut self, mut op: Value, plays: bool) {
        if !self.finish_editing() {
            return;
        }
        let slides = self.chosen_slides();
        let reach = if slides.len() > 1 {
            Reach::Deck
        } else {
            Reach::Slide
        };
        op["op"] = "set_transition".into();
        op["slides"] = json!(slides);
        if self.edit(reach, vec![op]).is_some() && plays {
            self.rehearse(Moves::Transition);
        }
    }

    /// Gives every slide the transition of this one, with its sound.
    fn spread_transition(&mut self) {
        if !self.finish_editing() {
            return;
        }
        let mut op = transition_fields(self.transition());
        op["op"] = "set_transition".into();
        op["all"] = true.into();
        let mut files = Files::new();
        match self.transition().and_then(|own| own.sound.as_ref()) {
            None => op["sound"] = "none".into(),
            Some(Sound::Stop) => op["sound"] = "stop_previous".into(),
            Some(Sound::Play {
                file, name, loops, ..
            }) => {
                let bytes = match file {
                    MediaFile::Inside(part) => self.now.deck.media_bytes(part).ok(),
                    _ => None,
                };
                // Without its file, the others keep the sounds they have.
                if let Some(bytes) = bytes {
                    op["sound"] = name.as_str().into();
                    op["loop_sound"] = (*loops).into();
                    files.insert(name.clone(), bytes.to_vec());
                }
            }
        }
        self.edit_with(Reach::Deck, "", vec![op], &files);
    }

    /// Runs an operation that gives a transition or animation a sound, and plays it.
    pub(super) fn give_sound(&mut self, op: Value, files: &Files) {
        let is_transition = op["op"] == "set_transition";
        if !self.finish_editing() {
            return;
        }
        let reach = if op["slides"].as_array().is_some_and(|s| s.len() > 1) {
            Reach::Deck
        } else {
            Reach::Slide
        };
        let moves = match op["animation"].as_u64() {
            Some(number) => Moves::Animation(number as usize),
            None => Moves::Transition,
        };
        let is_here = is_transition || op["slide"] == self.slide.as_str();
        if self.edit_with(reach, "", vec![op], files).is_some() && is_here {
            self.rehearse(moves);
        }
    }

    /// The operation that changes the sound of the transition, or of the chosen animation.
    fn sound_op(&self, of: SoundOf) -> Option<Value> {
        Some(match of {
            SoundOf::Transition => {
                json!({ "op": "set_transition", "slides": self.chosen_slides() })
            }
            SoundOf::Animation => json!({
                "op": "change_animation", "slide": self.slide,
                "animation": self.picked_animation()?
            }),
        })
    }

    fn change_sound(&mut self, of: SoundOf, sound: &str) {
        if let Some(mut op) = self.sound_op(of) {
            op["sound"] = sound.into();
            self.give_sound(op, &Files::new());
        }
    }

    /// Where the editor plays a video or sound now, in seconds of what is left of it.
    fn moment(&self, media: &Media) -> Option<f64> {
        let open = self.preview.as_ref()?;
        (open.of.slide == self.slide && open.of.media == *media).then(|| open.moment())?
    }

    fn change_bookmarks(&mut self, change: impl FnOnce(&mut Vec<Value>)) {
        let Some(media) = self.chosen_media() else {
            return;
        };
        let own = media.bookmarks.iter();
        let own = own.map(|own| json!({ "name": own.name, "time": own.at }));
        let mut own: Vec<Value> = own.collect();
        change(&mut own);
        self.change_media(json!({ "bookmarks": own }));
    }

    fn add_bookmark(&mut self) {
        let Some(media) = self.chosen_media() else {
            return;
        };
        let Some(at) = self.moment(media) else { return };
        let at = at + f64::from(media.trim.0);
        let is_free = |n: &usize| {
            let name = format!("Bookmark {n}");
            media.bookmarks.iter().all(|own| own.name != name)
        };
        let number = (1..).find(is_free).unwrap_or_default();
        self.change_bookmarks(|own| {
            own.push(json!({ "name": format!("Bookmark {number}"), "time": at }));
        });
    }

    fn remove_bookmark(&mut self, name: &str) {
        self.change_bookmarks(|own| own.retain(|own| own["name"] != name));
    }

    /// Asks for the picture of a video at the moment where it is.
    fn choose_cover(&mut self) {
        let Some((media, op)) = self.chosen_media().zip(self.media_op()) else {
            return;
        };
        let source = self.preview.as_ref().and_then(|p| p.source());
        let (Some(at), Some(source)) = (self.moment(media), source) else {
            return;
        };
        let cover = Cover {
            source: source.clone(),
            at: at + f64::from(media.trim.0),
            op,
        };
        self.worker.make_cover(cover);
    }

    /// The operation that changes the chosen video or sound.
    fn media_op(&self) -> Option<Value> {
        let shape = &self.chosen_media()?.shape;
        Some(json!({ "op": "set_media", "slide": self.slide, "shape": shape }))
    }

    fn change_media(&mut self, fields: Value) {
        let (Some(mut op), Value::Object(fields)) = (self.media_op(), fields) else {
            return;
        };
        if self.finish_editing() {
            for (name, value) in fields {
                op[name] = value;
            }
            self.edit(Reach::Slide, vec![op]);
        }
    }
}
