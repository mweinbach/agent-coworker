//! What moves on a slide, in words that operations take.

use std::sync::Arc;

use serde_json::{Map, Value, json};

use super::sound::{Sound, find_files};
use super::{
    Class, Effect, EffectKind, Media, MediaFile, Part, Row, Spread, Start, Timeline, Transition,
};
use crate::render::Rect;
use crate::slides::{Deck, DrawOptions};

impl Start {
    pub const ALL: [Self; 3] = [Self::Click, Self::With, Self::After];

    pub fn name(self) -> &'static str {
        match self {
            Self::Click => "on_click",
            Self::With => "with_previous",
            Self::After => "after_previous",
        }
    }
}

impl Class {
    /// Those that people choose. Media has settings of its own.
    pub const CHOICES: [Self; 4] = [Self::Entrance, Self::Emphasis, Self::Exit, Self::Path];

    pub fn name(self) -> &'static str {
        match self {
            Self::Entrance => "entrance",
            Self::Emphasis => "emphasis",
            Self::Exit => "exit",
            Self::Path => "path",
            Self::Media => "media",
        }
    }
}

impl Row<'_> {
    /// The effect that starts it. A row always has one.
    pub fn first(&self) -> &Effect {
        self.effects[0]
    }

    /// The known effect it is, with its direction.
    pub fn kind(&self) -> Option<(EffectKind, &'static str)> {
        EffectKind::of(self.first())
    }

    pub fn is_by_paragraph(&self) -> bool {
        self.effects
            .iter()
            .any(|e| matches!(e.part, Part::Paragraphs(..)))
    }

    /// How it goes through words or letters.
    pub fn spread(&self) -> Option<Spread> {
        self.effects.iter().find_map(|e| e.spread)
    }

    /// How the row starts. Only the first of its paragraphs may wait for a click.
    fn to_json(&self, number: usize) -> Value {
        let first = self.first();
        let seconds = |v: f32| (f64::from(v) * 1000.0).round() / 1000.0;
        let mut out = Map::new();
        let mut put = |key: &str, value: Value| out.insert(key.to_owned(), value);
        put("animation", number.into());
        put("shape", first.shape.as_str().into());
        put("kind", first.class.name().into());
        match self.kind() {
            Some((kind, direction)) => {
                put("effect", kind.name.into());
                if !direction.is_empty() {
                    put("direction", direction.into());
                }
            }
            None if first.class == Class::Media => {
                put("effect", "play".into());
            }
            None => {
                put("effect", "other".into());
                put("note", "PowerPoint knows this effect. It plays here by its steps, and can be timed, moved, or removed.".into());
            }
        }
        put("start", first.start.name().into());
        put("duration", seconds(first.pace.duration).into());
        if first.delay > 0.0 {
            put("delay", seconds(first.delay).into());
        }
        if first.is_endless() {
            put(
                "repeat",
                if first.until_click {
                    "until_click"
                } else {
                    "until_end"
                }
                .into(),
            );
        } else if first.pace.repeat != 1.0 {
            put("repeat", seconds(first.pace.repeat).into());
        }
        if self.is_by_paragraph() {
            put("by_paragraph", true.into());
        }
        if let Some(spread) = self.spread() {
            put("text_by", spread.unit.name().into());
            if first.pace.duration > 0.0 {
                let share = spread.gap / first.pace.duration;
                put("text_delay", (share * 100.0).round().into());
            }
        }
        if first.bounce > 0.0 {
            let own = first.bounce * first.pace.duration;
            put("bounce_end", seconds(own).into());
        }
        if let Some(sound) = &first.sound {
            put("sound", sound.word().into());
        }
        if let Some(cause) = self.trigger {
            put("trigger", cause.shape.as_str().into());
            if let Some(bookmark) = &cause.bookmark {
                put("bookmark", bookmark.as_str().into());
            }
        }
        Value::Object(out)
    }
}

impl Transition {
    fn to_json(&self) -> Value {
        let mut out = json!({ "type": self.name, "duration": self.duration });
        if let Some(direction) = self.direction {
            out["direction"] = direction.into();
        }
        if !self.on_click {
            out["advance_on_click"] = false.into();
        }
        if let Some(after) = self.after {
            out["advance_after_seconds"] = after.into();
        }
        if let Some(sound) = &self.sound {
            out["sound"] = sound.word().into();
            if matches!(sound, Sound::Play { loops: true, .. }) {
                out["loop_sound"] = true.into();
            }
        }
        out
    }
}

impl Media {
    fn to_json(&self) -> Value {
        let mut out = Map::new();
        let mut put = |key: &str, value: Value| out.insert(key.to_owned(), value);
        put("shape", self.shape.as_str().into());
        put("type", if self.is_video { "video" } else { "sound" }.into());
        match &self.file {
            MediaFile::Inside(part) => put("file", part.rsplit('/').next().unwrap_or(part).into()),
            MediaFile::Linked(link) => put("linked_file", link.as_str().into()),
            MediaFile::Online(link) => put("online", link.as_str().into()),
            MediaFile::Missing => put("missing", true.into()),
        };
        put("start", self.start.name().into());
        put("volume", (self.volume * 100.0).round().into());
        let flags = [
            ("muted", self.is_muted),
            ("loop", self.loops),
            ("hide_when_stopped", self.hides_when_stopped),
            ("full_screen", self.full_screen),
            ("rewind", self.rewinds),
            ("across_slides", self.plays_across_slides()),
        ];
        for (name, _) in flags.into_iter().filter(|(_, on)| *on) {
            put(name, true.into());
        }
        let times = [
            ("trim_start", self.trim.0),
            ("trim_end", self.trim.1),
            ("fade_in", self.fade.0),
            ("fade_out", self.fade.1),
        ];
        for (name, seconds) in times.into_iter().filter(|(_, s)| *s > 0.0) {
            put(name, seconds.into());
        }
        if !self.bookmarks.is_empty() {
            let own = self.bookmarks.iter();
            let own = own.map(|own| json!({ "name": own.name, "time": own.at }));
            put("bookmarks", own.collect());
        }
        if !self.captions.is_empty() {
            let own = self.captions.iter();
            let own = own.map(|own| json!({ "label": own.label, "language": own.language }));
            put("captions", own.collect());
        }
        Value::Object(out)
    }
}

/// Everything on a slide that moves or plays.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Motion {
    pub timeline: Timeline,
    /// What the layout and the master move here, before that. It can't be edited on the slide.
    pub inherited: Timeline,
    pub transition: Option<Transition>,
    pub media: Vec<Media>,
}

impl Motion {
    /// The fields that reading a slide adds.
    pub(crate) fn write_json(&self, out: &mut Map<String, Value>) {
        if let Some(transition) = &self.transition {
            out.insert("transition".into(), transition.to_json());
        }
        let rows = self.timeline.rows();
        if !rows.is_empty() {
            let rows = rows.iter().enumerate().map(|(i, row)| row.to_json(i + 1));
            out.insert("animations".into(), rows.collect());
        }
        let rows = self.inherited.rows();
        if !rows.is_empty() {
            let rows = rows.iter().map(|row| {
                let mut own = row.to_json(0);
                own.as_object_mut().map(|own| own.remove("animation"));
                own
            });
            out.insert("animations_from_layout".into(), rows.collect());
        }
        if !self.media.is_empty() {
            out.insert(
                "media".into(),
                self.media.iter().map(Media::to_json).collect(),
            );
        }
    }
}

/// A video or sound and where it is, in shares of the slide.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaSpot {
    pub shape: String,
    pub name: String,
    pub is_video: bool,
    pub area: Rect,
}

impl Deck {
    pub fn motion(&self, part: &str) -> Result<Motion, String> {
        let chain = self.chain(part)?;
        let slide = &chain.slide.root;
        let mut timeline = Timeline::read(slide, &chain.scheme);
        let mut transition = Transition::read(slide);
        find_files(&self.package, part, transition.as_mut(), &mut timeline);
        let media = super::media::read(&self.package, part, slide, &timeline);
        Ok(Motion {
            inherited: super::inherit::read(&self.package, &chain),
            transition,
            media,
            timeline,
        })
    }

    /// About how many bytes the file of the presentation takes, and rather too many than too few.
    pub fn weight(&self) -> usize {
        self.package.weight()
    }

    /// Where the video and sound of a slide are.
    pub(in crate::slides) fn media_spots(&self, part: &str) -> Vec<MediaSpot> {
        let media = self.motion(part).map(|m| m.media).unwrap_or_default();
        if media.is_empty() {
            return Vec::new();
        }
        let shapes = self.draw(part, 1, DrawOptions::default());
        let shapes = shapes.map(|drawn| drawn.shapes).unwrap_or_default();
        let (w, h) = self.size();
        let spots = media.into_iter().filter_map(|media| {
            let shape = shapes.iter().find(|s| s.id == media.shape)?;
            let r = shape.bounds();
            Some(MediaSpot {
                name: shape.name.clone(),
                shape: media.shape,
                is_video: media.is_video,
                area: Rect::new(r.x / w, r.y / h, r.w / w, r.h / h),
            })
        });
        spots.collect()
    }

    /// A video or sound that is a part of the presentation.
    pub fn media_bytes(&self, part: &str) -> Result<Arc<[u8]>, String> {
        self.package.bytes(part)
    }
}
