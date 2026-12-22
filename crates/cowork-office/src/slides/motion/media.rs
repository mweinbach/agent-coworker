//! Video and sound on a slide: where they come from and how they play.

use super::write::{Entry, entries, put_entries, root_list, sequence, tidy};
use super::{Class, Command, Effect, Start, Timeline};
use crate::slides::package::Package;
use crate::slides::theme::percent;
use crate::slides::xml::{Element, Node, escape, snippet};

const P14: &str = "http://schemas.microsoft.com/office/powerpoint/2010/main";
/// The extension of a picture that holds its media.
const MEDIA_EXT: &str = "{DAA4B4D4-6D71-4841-9C94-3DE7FCFB9230}";
/// Media on one slide. More are shown as pictures only.
const MAX_MEDIA: usize = 200;
/// PowerPoint writes this many slides for sound that never stops.
const ALL_SLIDES: u32 = 999;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaFile {
    /// A part of the presentation.
    Inside(String),
    /// A file beside the presentation, as the link is written.
    Linked(String),
    /// An address on the internet. It is never opened from here.
    Online(String),
    Missing,
}

/// What starts a video or sound. A click on it always plays and pauses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaStart {
    OnClick,
    Automatic,
    /// Its turn comes among the animations.
    InSequence,
}

impl MediaStart {
    pub const ALL: [Self; 3] = [Self::Automatic, Self::OnClick, Self::InSequence];

    pub fn name(self) -> &'static str {
        match self {
            Self::OnClick => "on_click",
            Self::Automatic => "automatic",
            Self::InSequence => "in_sequence",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Media {
    /// The number of the shape in the slide.
    pub shape: String,
    pub is_video: bool,
    pub file: MediaFile,
    pub start: MediaStart,
    /// From 0 to 1.
    pub volume: f32,
    pub is_muted: bool,
    pub loops: bool,
    pub hides_when_stopped: bool,
    pub full_screen: bool,
    pub rewinds: bool,
    /// Slides it goes on for, with its own.
    pub slides: u32,
    /// Seconds left out at the start and the end.
    pub trim: (f32, f32),
    /// Seconds over which the sound comes and goes.
    pub fade: (f32, f32),
}

impl Media {
    pub fn plays_across_slides(&self) -> bool {
        self.slides > 1
    }
}

/// The element that says a picture is a video or sound.
pub(crate) fn source_of(shape: &Element) -> Option<&Element> {
    let properties = shape.elements().find_map(|e| e.child("nvPr"))?;
    properties.elements().find(|e| {
        matches!(
            e.local(),
            "videoFile" | "audioFile" | "quickTimeFile" | "wavAudioFile"
        )
    })
}

/// The newer form beside it, which holds the file and how it is trimmed.
fn new_form(shape: &Element) -> Option<&Element> {
    let properties = shape.elements().find_map(|e| e.child("nvPr"))?;
    let list = properties.child("extLst")?;
    list.elements().find_map(|ext| ext.child("media"))
}

fn is_online(target: &str) -> bool {
    let lower = target.trim().to_ascii_lowercase();
    [
        "http://", "https://", "rtsp://", "mms://", "ftp://", "//", "\\\\",
    ]
    .iter()
    .any(|start| lower.starts_with(start))
}

fn file_of(package: &Package, part: &str, shape: &Element) -> MediaFile {
    let ids = [new_form(shape), source_of(shape)].into_iter().flatten();
    let ids = ids.flat_map(|e| ["embed", "link"].map(|name| e.prefixed(name)));
    let mut found = MediaFile::Missing;
    for id in ids.flatten() {
        let Some(rel) = package.rel(part, id) else {
            continue;
        };
        if !rel.external {
            if package.has(&rel.target) {
                return MediaFile::Inside(rel.target);
            }
        } else if is_online(&rel.target) {
            found = MediaFile::Online(rel.target);
        } else if !matches!(found, MediaFile::Online(_)) {
            found = MediaFile::Linked(rel.target);
        }
    }
    found
}

/// The `p:video` or `p:audio` of a shape in the timing.
fn node_of<'a>(slide: &'a Element, shape: &str) -> Option<&'a Element> {
    let list = slide.path(&["timing", "tnLst", "par", "cTn", "childTnLst"])?;
    list.elements().find(|e| {
        let node = e.child("cMediaNode");
        let target = node.and_then(|n| n.path(&["tgtEl", "spTgt"]));
        target.and_then(|t| t.attr("spid")) == Some(shape)
    })
}

fn read_one(
    package: &Package,
    part: &str,
    slide: &Element,
    timeline: &Timeline,
    shape: &Element,
) -> Option<Media> {
    let source = source_of(shape)?;
    let id = shape
        .elements()
        .find_map(|e| e.child("cNvPr"))?
        .attr("id")?;
    let time = |e: Option<&Element>, name: &str| {
        let ms = e.and_then(|e| e.num(name)).unwrap_or(0.0);
        if ms.is_finite() {
            (ms / 1000.0).clamp(0.0, super::MAX_SECONDS)
        } else {
            0.0
        }
    };
    let new = new_form(shape);
    let (trim, fade) = (
        new.and_then(|m| m.child("trim")),
        new.and_then(|m| m.child("fade")),
    );
    let holder = node_of(slide, id);
    let node = holder.and_then(|e| e.child("cMediaNode"));
    let own = node.and_then(|n| n.child("cTn"));
    let plays = |e: &&Effect| e.shape == id && matches!(e.command, Some(Command::Play { .. }));
    let first = timeline.steps.iter().flat_map(|s| &s.effects).find(plays);
    Some(Media {
        shape: id.to_owned(),
        is_video: matches!(source.local(), "videoFile" | "quickTimeFile"),
        file: file_of(package, part, shape),
        start: match first.map(|e| e.start) {
            None => MediaStart::OnClick,
            Some(Start::Click) => MediaStart::InSequence,
            Some(_) => MediaStart::Automatic,
        },
        volume: node
            .and_then(|n| Some(percent(n.attr("vol")?)?.clamp(0.0, 1.0)))
            .unwrap_or(if node.is_some() { 0.5 } else { 1.0 }),
        is_muted: node.and_then(|n| n.flag("mute")).unwrap_or(false),
        loops: own.and_then(|n| n.attr("repeatCount")) == Some("indefinite"),
        hides_when_stopped: node.and_then(|n| n.flag("showWhenStopped")) == Some(false),
        full_screen: holder.and_then(|n| n.flag("fullScrn")).unwrap_or(false),
        rewinds: own.and_then(|n| n.attr("fill")) == Some("remove"),
        slides: node
            .and_then(|n| n.attr("numSld")?.parse().ok())
            .unwrap_or(1)
            .clamp(1, ALL_SLIDES),
        trim: (time(trim, "st"), time(trim, "end")),
        fade: (time(fade, "in"), time(fade, "out")),
    })
}

/// The video and sound of a slide.
pub(crate) fn read(
    package: &Package,
    part: &str,
    slide: &Element,
    timeline: &Timeline,
) -> Vec<Media> {
    let mut out = Vec::new();
    if let Some(tree) = slide.path(&["cSld", "spTree"]) {
        tree.walk(&mut |e| {
            if out.len() < MAX_MEDIA && matches!(e.local(), "pic" | "sp" | "graphicFrame") {
                out.extend(read_one(package, part, slide, timeline, e));
            }
        });
    }
    out
}

/// Copies the settings of copied media to another slide. `numbers` leads from the old numbers of
/// shapes to the new ones.
pub(crate) fn bring_nodes(
    from: &Element,
    to: &mut Element,
    numbers: &std::collections::HashMap<String, String>,
) -> Result<(), String> {
    for (old, new) in numbers {
        let Some(node) = node_of(from, old) else {
            continue;
        };
        let mut node = node.clone();
        if let Some(target) = node.path_mut(&["cMediaNode", "tgtEl", "spTgt"]) {
            target.set("spid", new.clone());
        }
        root_list(to)?.push(node);
    }
    tidy(to);
    Ok(())
}

/// Changes to how media plays. What is missing stays as it is.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct MediaWish {
    pub start: Option<MediaStart>,
    pub volume: Option<f32>,
    pub is_muted: Option<bool>,
    pub loops: Option<bool>,
    pub hides_when_stopped: Option<bool>,
    pub full_screen: Option<bool>,
    pub rewinds: Option<bool>,
    pub across_slides: Option<bool>,
    pub trim: (Option<f32>, Option<f32>),
    pub fade: (Option<f32>, Option<f32>),
    /// Seconds the file takes, which later animations wait for.
    pub length: Option<f32>,
}

/// One effect that starts, or plays and pauses, the media of a shape.
fn command(shape: &str, preset: u32, cmd: &str, seconds: f32) -> Result<Element, String> {
    snippet(&format!(
        r#"<p:par><p:cTn id="0" presetID="{preset}" presetClass="mediacall" presetSubtype="0" fill="hold" nodeType="clickEffect"><p:stCondLst><p:cond delay="0"/></p:stCondLst><p:childTnLst><p:cmd type="call" cmd="{cmd}"><p:cBhvr><p:cTn id="0" dur="{:.0}" fill="hold"/><p:tgtEl><p:spTgt spid="{}"/></p:tgtEl></p:cBhvr></p:cmd></p:childTnLst></p:cTn></p:par>"#,
        (seconds * 1000.0).max(1.0),
        escape(shape)
    ))
}

impl MediaWish {
    /// Applies the settings to the media of a shape. `timeline` is how the slide plays now.
    pub fn write(
        &self,
        slide: &mut Element,
        media: &Media,
        timeline: &Timeline,
    ) -> Result<(), String> {
        let shape = media.shape.as_str();
        self.write_node(slide, media)?;
        if sequence(slide, Some(shape)).is_none() {
            let click = Entry {
                start: Start::Click,
                delay: 0.0,
                length: 0.0,
                node: command(shape, 2, "togglePause", 0.0)?,
            };
            put_entries(slide, Some(shape), vec![click])?;
        }
        if let Some(start) = self.start.filter(|s| *s != media.start) {
            let effects: Vec<&Effect> = timeline.steps.iter().flat_map(|s| &s.effects).collect();
            let own = |e: &Effect| e.shape == shape && e.class == Class::Media;
            let mut list = match sequence(slide, None) {
                Some(main) => entries(main, &effects)?,
                None => Vec::new(),
            };
            let mut old = effects.iter().map(|e| own(e));
            list.retain(|_| !old.next().unwrap_or(false));
            let length = self.length.unwrap_or(0.0);
            let play = |start| -> Result<Entry, String> {
                Ok(Entry {
                    start,
                    delay: 0.0,
                    length,
                    node: command(shape, 1, "playFrom(0.0)", length)?,
                })
            };
            match start {
                MediaStart::OnClick => {}
                MediaStart::InSequence => list.push(play(Start::Click)?),
                MediaStart::Automatic => {
                    // Beside what starts with the slide already, so that nothing waits for it.
                    let at = usize::from(list.first().is_some_and(|e| e.start != Start::Click));
                    list.insert(at, play(Start::With)?);
                }
            }
            put_entries(slide, None, list)?;
        }
        tidy(slide);
        Ok(())
    }

    fn write_node(&self, slide: &mut Element, media: &Media) -> Result<(), String> {
        let shape = media.shape.as_str();
        if node_of(slide, shape).is_none() {
            let kind = if media.is_video { "video" } else { "audio" };
            let new = snippet(&format!(
                r#"<p:{kind}><p:cMediaNode vol="80000"><p:cTn id="0" fill="hold" display="0"><p:stCondLst><p:cond delay="indefinite"/></p:stCondLst></p:cTn><p:tgtEl><p:spTgt spid="{}"/></p:tgtEl></p:cMediaNode></p:{kind}>"#,
                escape(shape)
            ))?;
            root_list(slide)?.push(new);
        }
        let holder = root_list(slide)?.elements_mut().find(|e| {
            let target = e.path(&["cMediaNode", "tgtEl", "spTgt"]);
            target.and_then(|t| t.attr("spid")) == Some(shape)
        });
        let holder = holder.ok_or("The slide has no settings for this media.")?;
        let flag = |e: &mut Element, name: &str, on: Option<bool>, usual: bool| match on {
            Some(on) if on == usual => e.unset(name),
            Some(on) => e.set(name, if on { "1" } else { "0" }),
            None => {}
        };
        if holder.is("video") {
            flag(holder, "fullScrn", self.full_screen, false);
        }
        let node = holder
            .child_mut("cMediaNode")
            .ok_or("The slide has no settings for this media.")?;
        if let Some(volume) = self.volume {
            node.set("vol", format!("{:.0}", volume.clamp(0.0, 1.0) * 100_000.0));
        }
        flag(node, "mute", self.is_muted, false);
        flag(
            node,
            "showWhenStopped",
            self.hides_when_stopped.map(|on| !on),
            true,
        );
        match self.across_slides {
            Some(true) => node.set("numSld", ALL_SLIDES.to_string()),
            Some(false) => node.unset("numSld"),
            None => {}
        }
        if let Some(own) = node.child_mut("cTn") {
            match self.loops {
                Some(true) => own.set("repeatCount", "indefinite"),
                Some(false) => own.unset("repeatCount"),
                None => {}
            }
            if let Some(rewinds) = self.rewinds {
                own.set("fill", if rewinds { "remove" } else { "hold" });
            }
        }
        Ok(())
    }

    /// Puts what is cut off, and how the sound comes and goes, into the shape itself.
    pub fn write_shape(&self, shape: &mut Element) -> Result<(), String> {
        let is_empty = self.trim == (None, None) && self.fade == (None, None);
        if is_empty {
            return Ok(());
        }
        let properties = shape.elements_mut().find_map(|e| e.child_mut("nvPr"));
        let media = properties
            .and_then(|p| p.child_mut("extLst"))
            .and_then(|list| list.elements_mut().find_map(|ext| ext.child_mut("media")))
            .ok_or("This media was made by an older program, so it can't be cut or faded. Insert the file again.")?;
        // The format fixes the order: trim, fade, then bookmarks.
        for (name, before, (first, last), values) in [
            ("trim", &[] as &[&str], ("st", "end"), self.trim),
            ("fade", &["trim"], ("in", "out"), self.fade),
        ] {
            if values == (None, None) {
                continue;
            }
            let prefix = media
                .name
                .split_once(':')
                .map_or("p14", |(p, _)| p)
                .to_owned();
            let e = media.ensure(&format!("{prefix}:{name}"), before);
            for (key, value) in [(first, values.0), (last, values.1)] {
                match value {
                    Some(seconds) if seconds > 0.0 => {
                        e.set(key, format!("{:.0}", seconds * 1000.0))
                    }
                    Some(_) => e.unset(key),
                    None => {}
                }
            }
            if e.attrs.is_empty() {
                media.remove(name);
            }
        }
        Ok(())
    }
}

/// Makes a picture a video or sound. The ids are links of the slide.
pub(crate) fn mark(
    shape: &mut Element,
    is_video: bool,
    link: &str,
    media: Option<&str>,
) -> Result<(), String> {
    let properties = shape
        .elements_mut()
        .find_map(|e| e.child_mut("nvPr"))
        .ok_or("This shape can't hold media.")?;
    let kind = if is_video { "videoFile" } else { "audioFile" };
    let source = snippet(&format!(r#"<a:{kind} r:link="{link}"/>"#))?;
    properties.insert_after(&["ph"], source);
    let kept = media.map_or_else(
        || format!(r#"r:link="{link}""#),
        |id| format!(r#"r:embed="{id}""#),
    );
    let ext = snippet(&format!(
        r#"<p:ext uri="{MEDIA_EXT}"><p14:media xmlns:p14="{P14}" {kept}/></p:ext>"#
    ))?;
    let list = properties.ensure("p:extLst", &["ph", kind, "custDataLst"]);
    list.children.push(Node::Element(ext));
    Ok(())
}
