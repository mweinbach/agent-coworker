//! Sounds that come with a transition or an animation, rather than from a shape on the slide.

use super::{Media, MediaFile, MediaStart, Timeline, Transition};
use crate::slides::package::Package;
use crate::slides::theme::percent;
use crate::slides::xml::{Element, Node, escape, snippet};

const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

#[derive(Debug, Clone, PartialEq)]
pub enum Sound {
    Play {
        /// The relationship of the slide that leads to the file.
        link: String,
        file: MediaFile,
        name: String,
        /// Goes on until the next of these sounds.
        loops: bool,
        /// From 0 to 1.
        volume: f32,
    },
    /// Ends the one that still plays.
    Stop,
}

impl Sound {
    fn play(e: &Element, loops: bool, volume: f32) -> Option<Self> {
        Some(Self::Play {
            link: e.prefixed("embed")?.to_owned(),
            file: MediaFile::Missing,
            name: e.attr("name").unwrap_or_default().to_owned(),
            loops,
            volume,
        })
    }

    /// The sound in `p:sndAc` of a transition.
    pub(super) fn of_transition(transition: &Element) -> Option<Self> {
        let own = transition.child("sndAc")?;
        if own.child("endSnd").is_some() {
            return Some(Self::Stop);
        }
        let start = own.child("stSnd")?;
        let loops = start.flag("loop").unwrap_or(false);
        Self::play(start.child("snd")?, loops, 1.0)
    }

    /// The sound among what goes with an effect, `p:subTnLst`.
    pub(super) fn of_effect(list: &Element) -> Option<Self> {
        list.elements().find_map(|e| match e.local() {
            "audio" => {
                let node = e.child("cMediaNode")?;
                let volume = node.attr("vol").and_then(percent).unwrap_or(1.0);
                let is_muted = node.flag("mute").unwrap_or(false);
                let volume = if is_muted {
                    0.0
                } else {
                    volume.clamp(0.0, 1.0)
                };
                let target = node.child("tgtEl")?.child("sndTgt")?;
                let loops = node.child("cTn").and_then(|n| n.attr("repeatCount"));
                Self::play(target, loops == Some("indefinite"), volume)
            }
            "cmd" => stops(e).then_some(Self::Stop),
            _ => None,
        })
    }

    /// The same settings that a sound on the slide has.
    pub fn media(&self) -> Option<Media> {
        let Self::Play {
            file,
            loops,
            volume,
            ..
        } = self
        else {
            return None;
        };
        Some(Media {
            bookmarks: Vec::new(),
            captions: Vec::new(),
            captions_on_slide: false,
            shape: String::new(),
            is_video: false,
            file: file.clone(),
            start: MediaStart::Automatic,
            volume: *volume,
            is_muted: false,
            loops: *loops,
            hides_when_stopped: false,
            full_screen: false,
            rewinds: false,
            slides: 1,
            trim: (0.0, 0.0),
            fade: (0.0, 0.0),
        })
    }

    /// How operations and readers call it.
    pub(super) fn word(&self) -> &str {
        match self {
            Self::Play { name, .. } => name,
            Self::Stop => STOP,
        }
    }

    fn find(&mut self, package: &Package, part: &str) {
        let Self::Play { link, file, .. } = self else {
            return;
        };
        // One that is not in the presentation is never looked for.
        let rel = package.rel(part, link).filter(|rel| !rel.external);
        if let Some(rel) = rel.filter(|rel| package.has(&rel.target)) {
            *file = MediaFile::Inside(rel.target);
        }
    }
}

/// The word for ending the sound before.
pub(crate) const STOP: &str = "stop_previous";

fn stops(e: &Element) -> bool {
    e.is("cmd") && e.attr("cmd") == Some("onstopaudio")
}

/// Fills in which files the sounds of a slide play.
pub(super) fn find_files(
    package: &Package,
    part: &str,
    transition: Option<&mut Transition>,
    timeline: &mut Timeline,
) {
    let own = transition.and_then(|t| t.sound.as_mut());
    for sound in own.into_iter().chain(timeline.sounds_mut()) {
        sound.find(package, part);
    }
}

/// The sound that an edit asks for.
pub(crate) enum NewSound {
    Silent,
    Stop,
    Play { link: String, name: String },
}

impl NewSound {
    /// `p:sndAc` for a transition.
    pub fn for_transition(&self) -> Result<Option<Element>, String> {
        let inner = match self {
            Self::Silent => return Ok(None),
            Self::Stop => "<p:endSnd/>".to_owned(),
            Self::Play { link, name } => format!(
                r#"<p:stSnd><p:snd xmlns:r="{REL}" r:embed="{}" name="{}"/></p:stSnd>"#,
                escape(link),
                escape(name)
            ),
        };
        snippet(&format!("<p:sndAc>{inner}</p:sndAc>")).map(Some)
    }

    /// Puts it into an effect in place of the sound that is there.
    pub fn set_for_effect(&self, effect: &mut Element) -> Result<(), String> {
        let node = effect.child_mut("cTn").ok_or("This effect is damaged.")?;
        let before = [
            "stCondLst",
            "endCondLst",
            "endSync",
            "iterate",
            "childTnLst",
        ];
        let list = node.ensure("p:subTnLst", &before);
        let plays = |e: &Element| {
            let target = e.path(&["cMediaNode", "tgtEl", "sndTgt"]);
            e.is("audio") && target.is_some()
        };
        list.children
            .retain(|n| !matches!(n, Node::Element(e) if stops(e) || plays(e)));
        // Number 0 becomes that of the effect once all numbers are known.
        let begin =
            r#"<p:stCondLst><p:cond evt="begin" delay="0"><p:tn val="0"/></p:cond></p:stCondLst>"#;
        let source = match self {
            Self::Silent => String::new(),
            Self::Stop => format!(
                r#"<p:cmd type="evt" cmd="onstopaudio"><p:cBhvr><p:cTn id="0" display="0" masterRel="sameClick">{begin}</p:cTn><p:tgtEl><p:sldTgt/></p:tgtEl></p:cBhvr></p:cmd>"#
            ),
            Self::Play { link, name } => format!(
                r#"<p:audio><p:cMediaNode><p:cTn id="0" display="0" masterRel="sameClick">{begin}<p:endCondLst><p:cond evt="onStopAudio" delay="0"><p:tgtEl><p:sldTgt/></p:tgtEl></p:cond></p:endCondLst></p:cTn><p:tgtEl><p:sndTgt xmlns:r="{REL}" r:embed="{}" name="{}"/></p:tgtEl></p:cMediaNode></p:audio>"#,
                escape(link),
                escape(name)
            ),
        };
        if !source.is_empty() {
            list.push(snippet(&source)?);
        }
        if list.elements().next().is_none() {
            node.remove("subTnLst");
        }
        Ok(())
    }
}
