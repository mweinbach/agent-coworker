//! Reads a video or sound that someone adds to a slide. A file that is too large for the
//! presentation stays where it is, and the presentation links to it.

use std::io::Read;
use std::path::{Component, Path};
use std::time::{Duration, Instant};

use cowork_office::render::{RasterPage, encode_png};
use cowork_office::slides::{Files, probe};
use rune::media::{MediaSource, Thumbnails, probe_media};
use rune::{FileDialogOptions, Tx};
use serde_json::{Value, json};

use super::super::worker::Goal;
use super::Place;
use super::find::HEAD;
use crate::state::AppState;
use crate::views::preview::office::slides::{DeckEditor, Reach, with};

const VIDEOS: [&str; 6] = ["mp4", "m4v", "mov", "avi", "wmv", "webm"];
const SOUNDS: [&str; 6] = ["mp3", "m4a", "wav", "aac", "aif", "aiff"];
/// The longest side of the picture that stands for a video.
const POSTER_SIDE: u32 = 1280;
/// How much of the slide a new video takes, at most.
const SHARE: f32 = 0.6;
const POSTER: &str = "poster.png";
const MAX_CAPTIONS: u64 = 4 * 1024 * 1024;
/// How long the system may take to find that picture.
const PATIENCE: Duration = Duration::from_secs(10);

enum Kept {
    Inside(Vec<u8>),
    /// The way to the file from the folder of the presentation.
    Linked(String),
}

/// A video or sound that is ready to go on a slide.
pub(in super::super) struct Added {
    kept: Kept,
    poster: Option<Vec<u8>>,
    seconds: Option<f64>,
    size: Option<(f32, f32)>,
}

pub(in super::super) fn is_media(path: &Path) -> bool {
    let kind = path.extension().unwrap_or_default().to_string_lossy();
    let kind = kind.to_ascii_lowercase();
    VIDEOS.contains(&kind.as_str()) || SOUNDS.contains(&kind.as_str())
}

/// The picture of a video at a moment.
pub(in super::super) fn poster(source: MediaSource, at: f64) -> Option<Vec<u8>> {
    let strip = Thumbnails::request(source).at(at).max_size(POSTER_SIDE);
    let strip = strip.start();
    let end = Instant::now() + PATIENCE;
    while !strip.is_done() {
        if Instant::now() > end {
            strip.cancel();
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let (width, height, rgba) = strip.frame(0)?.pixels().to_rgba()?;
    let page = RasterPage {
        width,
        height,
        rgba,
    };
    encode_png(&page).ok()
}

impl Place {
    /// The way from the folder of the presentation to a file in the same workspace.
    fn way_to(&self, path: &Path) -> Option<String> {
        let path = path.canonicalize().ok()?;
        let workspace = Path::new(&self.workspace).canonicalize().ok()?;
        let folder = Path::new(&self.deck).parent()?.canonicalize().ok()?;
        if !path.starts_with(&workspace) || !folder.starts_with(&workspace) {
            return None;
        }
        let shared = folder.components().zip(path.components());
        let shared = shared.take_while(|(a, b)| a == b).count();
        let up = folder.components().skip(shared).map(|_| "..".to_owned());
        let down = path.components().skip(shared).map(|part| match part {
            Component::Normal(name) => name.to_str().map(str::to_owned),
            _ => None,
        });
        let down: Vec<String> = down.collect::<Option<_>>()?;
        Some(up.chain(down).collect::<Vec<_>>().join("/"))
    }
}

/// Reads a file for a presentation that has `room` for so many more bytes.
pub(in super::super) fn read(path: &Path, place: &Place, room: u64) -> Result<Added, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let info = file.metadata().map_err(|e| e.to_string())?;
    let fits = info.len() <= room;
    let mut bytes = Vec::new();
    // The start of the file is enough to know what it is.
    let most = if fits { room } else { HEAD };
    let read = file.take(most).read_to_end(&mut bytes);
    read.map_err(|e| e.to_string())?;
    let kind = probe(&bytes)
        .filter(|_| info.is_file())
        .ok_or("PowerPoint can't play this kind of file. Use MP4, MOV, M4A, MP3, or WAV.")?;
    let source = MediaSource::File(path.to_owned());
    let known = probe_media(source.clone()).ok();
    let kept = if fits {
        Kept::Inside(bytes)
    } else {
        let way = place.way_to(path);
        Kept::Linked(way.ok_or("It is too large to go inside the presentation. Move it to the folder of this presentation and add it again. The presentation then links to it.")?)
    };
    let size = known.as_ref().and_then(|k| k.natural_size);
    let size = size.map(|(w, h)| (w as f32, h as f32)).or(kind.size);
    Ok(Added {
        kept,
        poster: kind.is_video.then(|| poster(source, 0.0)).flatten(),
        seconds: kind
            .seconds
            .map(f64::from)
            .or(known.and_then(|k| k.duration)),
        size: size.filter(|(w, h)| *w > 0.0 && *h > 0.0),
    })
}

/// Reads a sound for a transition or animation, which has to go inside the presentation.
pub(in super::super) fn read_sound(path: &Path, room: u64) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let info = file.metadata().map_err(|e| e.to_string())?;
    let is_fit = info.len() <= room;
    let mut bytes = Vec::new();
    let read = file
        .take(if is_fit { room } else { HEAD })
        .read_to_end(&mut bytes);
    read.map_err(|e| e.to_string())?;
    probe(&bytes)
        .filter(|kind| info.is_file() && kind.extension == "wav")
        .ok_or("PowerPoint takes only WAV files here.")?;
    if !is_fit {
        return Err("It is too large to go inside the presentation.".into());
    }
    Ok(bytes)
}

impl DeckEditor {
    pub(in super::super) fn place_sound(
        &mut self,
        path: &Path,
        mut op: Value,
        bytes: Result<Vec<u8>, String>,
    ) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        match bytes {
            Ok(bytes) => {
                op["sound"] = name.as_ref().into();
                let files = Files::from([(name.into_owned(), bytes)]);
                self.give_sound(op, &files);
            }
            Err(message) => self.error = Some(format!("Could not use {name}. {message}")),
        }
    }

    pub(in super::super) fn place_media(&mut self, path: &Path, added: Result<Added, String>) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let added = match added {
            Ok(added) => added,
            Err(message) => {
                self.error = Some(format!("Could not add {name}. {message}"));
                return;
            }
        };
        if !self.finish_editing() {
            return;
        }
        let mut op = json!({ "op": "add_media", "slide": self.slide });
        let mut files = Files::new();
        match added.kept {
            Kept::Inside(bytes) => {
                op["path"] = name.as_ref().into();
                files.insert(name.into_owned(), bytes);
            }
            Kept::Linked(way) => op["link"] = way.into(),
        }
        if let Some(seconds) = added.seconds {
            op["length"] = seconds.into();
        }
        if let Some((w, h)) = added.size {
            let (page_w, page_h) = self.now.deck.size();
            let zoom = (page_w * SHARE / w).min(page_h * SHARE / h);
            op["width"] = (w * zoom).into();
            op["height"] = (h * zoom).into();
        }
        if let Some(poster) = added.poster {
            op["poster"] = POSTER.into();
            files.insert(POSTER.to_owned(), poster);
        }
        if let Some(done) = self.edit_with(Reach::Slide, "", vec![op], &files) {
            let shape = done[0]["shape"].as_str().map(str::to_owned);
            self.selected = shape.into_iter().collect();
            self.panel.is_open = true;
        }
    }
}

pub(in super::super) fn read_captions(path: &Path) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    let read = file.take(MAX_CAPTIONS + 1).read_to_end(&mut bytes);
    read.map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_CAPTIONS {
        return Err("It is larger than 4 MB.".into());
    }
    Ok(bytes)
}

impl DeckEditor {
    /// Adds captions. The name of the file says which they are, such as "talk.de.vtt".
    pub(in super::super) fn place_captions(
        &mut self,
        path: &Path,
        mut op: Value,
        bytes: Result<Vec<u8>, String>,
    ) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let bytes = match bytes {
            Ok(bytes) => bytes,
            Err(message) => {
                self.error = Some(format!("Could not use {name}. {message}"));
                return;
            }
        };
        if self.finish_editing() {
            op["captions"] = name.as_ref().into();
            op["captions_label"] = path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into();
            let files = Files::from([(name.into_owned(), bytes)]);
            self.edit_with(Reach::Slide, "", vec![op], &files);
        }
    }

    /// Gives a video the picture that was made of one of its moments.
    pub(in super::super) fn place_cover(&mut self, mut op: Value, picture: Option<Vec<u8>>) {
        let Some(picture) = picture else {
            self.error = Some("There is no picture at this moment. Try another one.".into());
            return;
        };
        if self.finish_editing() {
            op["poster"] = POSTER.into();
            let files = Files::from([(POSTER.to_owned(), picture)]);
            self.edit_with(Reach::Slide, "", vec![op], &files);
        }
    }
}

pub(in super::super) fn choose(s: &mut AppState, tx: &mut Tx) {
    with(s, |e| e.menu = None);
    let options = FileDialogOptions {
        title: "Add a video or sound".into(),
        filters: vec![(
            "Video and sound".into(),
            VIDEOS
                .iter()
                .chain(&SOUNDS)
                .map(|k| (*k).to_owned())
                .collect(),
        )],
        ..Default::default()
    };
    tx.open_file(options, |s: &mut AppState, answer, _| {
        with(s, |e| match answer {
            Ok(Some(path)) => e.load(path, Goal::Slide),
            Ok(None) => {}
            Err(err) => e.error = Some(format!("Could not choose a file. {err}")),
        });
    });
}

/// Lets the user choose a WAV file for the transition or animation that `op` changes.
pub(in super::super) fn choose_sound(op: Value, tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Choose a sound".into(),
        filters: vec![("WAV sound".into(), vec!["wav".into()])],
        ..Default::default()
    };
    tx.open_file(options, |s: &mut AppState, answer, _| {
        with(s, |e| match answer {
            Ok(Some(path)) => e.load(path, Goal::Sound(op)),
            Ok(None) => {}
            Err(err) => e.error = Some(format!("Could not choose a file. {err}")),
        });
    });
}

/// Lets the user choose captions for the video or sound that `op` changes.
pub(in super::super) fn choose_captions(op: Value, tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Choose captions".into(),
        filters: vec![("WebVTT captions".into(), vec!["vtt".into()])],
        ..Default::default()
    };
    tx.open_file(options, |s: &mut AppState, answer, _| {
        with(s, |e| match answer {
            Ok(Some(path)) => e.load(path, Goal::Captions(op)),
            Ok(None) => {}
            Err(err) => e.error = Some(format!("Could not choose a file. {err}")),
        });
    });
}
