//! Captions of a video or sound: WebVTT files inside the presentation.

use super::media::MediaFile;
use crate::slides::package::Package;
use crate::slides::xml::{Element, Node, snippet};

/// Tracks of one video or sound, and lines in one of them.
const MAX_TRACKS: usize = 50;
const MAX_CAPTIONS: usize = 20_000;
/// Letters in one line.
const MAX_LETTERS: usize = 2_000;
const MAX_BYTES: usize = 4 * 1024 * 1024;
/// The extension of media that lists its captions.
const TRACKS_EXT: &str = "{3AFAAA56-56D3-431D-BCD4-E75A35582382}";
const P173: &str = "http://schemas.microsoft.com/office/powerpoint/2017/3/main";

/// The captions in one language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptionTrack {
    pub label: String,
    /// Such as "en-US". It can be missing.
    pub language: String,
    pub file: MediaFile,
}

/// Words that are shown for a while. Times are seconds of the file.
#[derive(Debug, Clone, PartialEq)]
pub struct Caption {
    pub from: f32,
    pub to: f32,
    pub text: String,
}

/// The tracks that `p14:media` lists, and whether they go below the slide instead of the video.
pub(super) fn tracks(package: &Package, part: &str, media: &Element) -> (Vec<CaptionTrack>, bool) {
    let lists = media
        .child("extLst")
        .into_iter()
        .flat_map(Element::elements);
    let Some(info) = lists.into_iter().find_map(|ext| ext.child("tracksInfo")) else {
        return (Vec::new(), false);
    };
    let list = info.child("trackLst").into_iter();
    let tracks = list.flat_map(|list| list.named("track")).take(MAX_TRACKS);
    let tracks = tracks.map(|track| CaptionTrack {
        label: track.attr("label").unwrap_or_default().to_owned(),
        language: track.attr("lang").unwrap_or_default().to_owned(),
        file: super::media::find_file(package, part, [track]),
    });
    (tracks.collect(), info.attr("displayLoc") == Some("slide"))
}

/// What to do with the captions of a video or sound.
pub(crate) enum NewCaptions {
    Remove,
    /// Takes the place of a track with the same label.
    Add {
        link: String,
        id: String,
        label: String,
        language: Option<String>,
    },
}

impl NewCaptions {
    /// Changes the list in `p14:media` below a shape.
    pub fn write(&self, media: &mut Element) -> Result<(), String> {
        let is_list = |n: &Node| matches!(n, Node::Element(e) if e.child("tracksInfo").is_some());
        let Self::Add {
            link,
            id,
            label,
            language,
        } = self
        else {
            if let Some(list) = media.child_mut("extLst") {
                list.children.retain(|n| !is_list(n));
                if list.elements().next().is_none() {
                    media.remove("extLst");
                }
            }
            return Ok(());
        };
        let list = media.ensure("p14:extLst", &["trim", "fade", "bmkLst"]);
        if !list.children.iter().any(is_list) {
            list.push(snippet(&format!(
                r#"<p:ext uri="{TRACKS_EXT}"><p173:tracksInfo xmlns:p173="{P173}" displayLoc="media"><p173:trackLst/></p173:tracksInfo></p:ext>"#
            ))?);
        }
        let tracks = list
            .elements_mut()
            .find_map(|ext| ext.path_mut(&["tracksInfo", "trackLst"]))
            .ok_or("The captions of this video or sound have an unusual form.")?;
        tracks
            .children
            .retain(|n| !matches!(n, Node::Element(e) if e.attr("label") == Some(label)));
        let prefix = tracks.name.split_once(':').map_or("p173", |(p, _)| p);
        let mut track = Element::new(&format!("{prefix}:track"));
        track.set("id", id);
        track.set("label", label);
        if let Some(language) = language {
            track.set("lang", language);
        }
        track.set("r:embed", link);
        tracks.push(track);
        Ok(())
    }
}

/// Seconds from "01:02:03.456" or "02:03.456".
fn seconds(raw: &str) -> Option<f32> {
    let mut out = 0.0f64;
    let mut count = 0;
    for part in raw.split(':') {
        let is_number = part.bytes().all(|b| b.is_ascii_digit() || b == b'.');
        let own: f64 = part.parse().ok().filter(|_| is_number)?;
        out = out * 60.0 + own;
        count += 1;
    }
    ((2..=3).contains(&count) && out <= f64::from(super::MAX_SECONDS)).then_some(out as f32)
}

/// The words without their marks for speakers, fonts, and times.
fn words(line: &str, out: &mut String) {
    let mut is_mark = false;
    let mut rest = line;
    while let Some(letter) = rest.chars().next() {
        let own = [
            ("&amp;", "&"),
            ("&lt;", "<"),
            ("&gt;", ">"),
            ("&nbsp;", "\u{a0}"),
            ("&lrm;", "\u{200e}"),
            ("&rlm;", "\u{200f}"),
        ];
        let own = own.into_iter().find(|(name, _)| rest.starts_with(name));
        let (read, word) = own.map_or((letter.len_utf8(), None), |(name, w)| (name.len(), Some(w)));
        match (letter, word) {
            ('<', _) => is_mark = true,
            ('>', _) if is_mark => is_mark = false,
            _ if is_mark => {}
            (_, Some(word)) => out.push_str(word),
            (letter, None) => out.push(letter),
        }
        rest = &rest[read..];
    }
}

/// Reads a WebVTT file. Lines it does not understand are left out.
pub fn captions(bytes: &[u8]) -> Vec<Caption> {
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(MAX_BYTES)]);
    let text = text.trim_start_matches('\u{feff}');
    if !text.starts_with("WEBVTT") {
        return Vec::new();
    }
    let mut out: Vec<Caption> = Vec::new();
    let mut is_open = false;
    for line in text.lines() {
        if let Some((from, to)) = line.split_once("-->") {
            // Settings, such as its place, come after the second time.
            let to = to.split_whitespace().next().unwrap_or_default();
            let times = seconds(from.trim()).zip(seconds(to));
            is_open = false;
            if let Some((from, to)) = times.filter(|(from, to)| to > from) {
                if out.len() >= MAX_CAPTIONS {
                    break;
                }
                let text = String::new();
                out.push(Caption { from, to, text });
                is_open = true;
            }
        } else if line.trim().is_empty() {
            is_open = false;
        } else if let Some(own) = out.last_mut().filter(|_| is_open)
            && own.text.len() < MAX_LETTERS
        {
            if !own.text.is_empty() {
                own.text.push('\n');
            }
            words(line, &mut own.text);
        }
    }
    out.retain(|own| !own.text.trim().is_empty());
    out.sort_by(|a, b| a.from.total_cmp(&b.from));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "\u{feff}WEBVTT - talk\n\nNOTE a note\n--\n\n1\n00:01.000 --> 00:02.500 line:0\n<v Ann>Hello &amp; <i>welcome</i>\nto &lt;Rust&gt;\n\n01:00:00.000 --> 01:00:01.000\r\nLate\r\n\n00:05.000 --> 00:04.000\nWrong\n\nx --> y\nWrong\n";

    #[test]
    fn reads_words_and_times() {
        let own = captions(FILE.as_bytes());
        assert_eq!(own.len(), 2);
        assert_eq!((own[0].from, own[0].to), (1.0, 2.5));
        assert_eq!(own[0].text, "Hello & welcome\nto <Rust>");
        assert_eq!((own[1].from, own[1].text.as_str()), (3600.0, "Late"));
        assert!(captions(b"1\n00:00:01,000 --> 00:00:02,000\nHi").is_empty());
    }

    #[test]
    fn damaged_files_never_break() {
        let mut seed = 7u32;
        let mut random = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize
        };
        for _ in 0..3_000 {
            let mut bytes = FILE.as_bytes().to_vec();
            for _ in 0..random() % 9 {
                let at = random() % bytes.len();
                match random() % 3 {
                    0 => bytes[at] = random() as u8,
                    1 => bytes.truncate(at.max(1)),
                    _ => bytes.insert(at, b"<>&:-.\n\0"[random() % 8]),
                }
            }
            for own in captions(&bytes) {
                assert!(own.from.is_finite() && own.to > own.from);
            }
        }
        let long = format!(
            "WEBVTT\n\n00:00.000 --> 00:01.000\n{}",
            "a\n".repeat(100_000)
        );
        assert!(captions(long.as_bytes())[0].text.len() <= MAX_LETTERS + 2);
    }
}
