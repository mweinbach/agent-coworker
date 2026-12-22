//! Finds the file that a video or sound on a slide plays. This can read from the disk, so it runs
//! away from the UI thread.

use std::io::Read as _;
use std::path::Path;
use std::sync::Arc;

use cowork_office::slides::{Caption, Deck, Media, MediaFile, captions, probe};
use rune::media::{MediaSource, MediaStream};
use url::Url;

use crate::views::chat::attachments::resolve_safe_local_path;

/// How much of a linked file tells what it is.
pub(super) const HEAD: u64 = 64 * 1024;

/// Where files that a presentation links to may be.
#[derive(Clone, Default, PartialEq)]
pub(in super::super) struct Place {
    pub(super) workspace: String,
    /// The path of the presentation.
    pub(super) deck: String,
}

/// A video or sound with what it plays.
#[derive(Clone)]
pub(in super::super) struct Film {
    pub media: Media,
    pub source: Result<MediaSource, Problem>,
    /// The words of every track, in the order of [`Media::captions`].
    pub captions: Arc<[Vec<Caption>]>,
}

impl Film {
    pub fn new(media: Media, source: Result<MediaSource, Problem>) -> Self {
        Self {
            media,
            source,
            captions: Arc::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(in super::super) enum Problem {
    /// It is on the internet, where nothing is opened without the user.
    Online(String),
    Missing,
    /// A linked file outside of the workspace.
    Outside,
    /// Not a format that is known here.
    Unknown,
    /// The system could not play it.
    Unplayable,
    /// The system has nothing to play video and sound with,
    NoPlayer,
    /// or not for this format.
    NoDecoder,
}

impl Problem {
    /// What the message of a player that failed means.
    pub fn of_failure(message: &str) -> Self {
        let has = |words: &str| message.contains(words);
        if has("GStreamer runtime library") || has("is not installed") || has("isn't installed") {
            Self::NoPlayer
        } else if has("missing GStreamer codec plugin") {
            Self::NoDecoder
        } else {
            Self::Unplayable
        }
    }

    pub fn message(&self) -> &'static str {
        match self {
            Self::Online(_) => "This video or sound is online, so it does not play here.",
            Self::Missing => "The file of this video or sound is missing.",
            Self::Outside => {
                "This video or sound is linked to a file outside of this workspace. Copy the file next to the presentation and insert it again."
            }
            Self::Unknown => "This file is not a video or sound that can play here.",
            Self::NoPlayer if cfg!(windows) => {
                "Windows has no player for video and sound. Add the Media Feature Pack in Settings, under Optional features, and start Cowork again."
            }
            Self::NoPlayer => {
                "This computer has no player for video and sound. Install GStreamer with its plugins good, bad, and libav, and start Cowork again."
            }
            Self::NoDecoder => {
                "This computer lacks the codec of this file. Install the GStreamer plugin libav (gstreamer1.0-libav on Ubuntu and Debian), and start Cowork again."
            }
            Self::Unplayable => {
                "This computer cannot play this format. Convert the file to MP4 or MP3 and insert it again."
            }
        }
    }
}

/// The local file that a link in the presentation at `deck` means.
fn linked(deck: &str, link: &str) -> Option<String> {
    let folder = Url::from_directory_path(Path::new(deck).parent()?).ok()?;
    let address = folder.join(link).ok()?;
    // Only a plain file address becomes a path. Everything else ends here.
    let path = (address.scheme() == "file").then(|| address.to_file_path().ok())??;
    path.into_os_string().into_string().ok()
}

impl Place {
    pub fn new(workspace: &str, deck: &str) -> Self {
        Self {
            workspace: workspace.to_owned(),
            deck: deck.to_owned(),
        }
    }

    /// Everything that a video or sound needs in a show. Only captions inside the presentation are
    /// read.
    pub fn film(&self, deck: &Deck, media: Media) -> Film {
        let tracks = media.captions.iter().map(|track| match &track.file {
            MediaFile::Inside(part) => {
                let bytes = deck.media_bytes(part);
                bytes.map_or_else(|_| Vec::new(), |bytes| captions(&bytes))
            }
            _ => Vec::new(),
        });
        let captions = tracks.collect();
        let source = self.find(deck, &media);
        Film {
            media,
            source,
            captions,
        }
    }

    pub fn find(&self, deck: &Deck, media: &Media) -> Result<MediaSource, Problem> {
        match &media.file {
            MediaFile::Missing => Err(Problem::Missing),
            MediaFile::Online(address) => Err(Problem::Online(address.clone())),
            MediaFile::Inside(part) => {
                let bytes: Arc<[u8]> = deck.media_bytes(part).map_err(|_| Problem::Missing)?;
                let kind = probe(&bytes).ok_or(Problem::Unknown)?;
                let stream = MediaStream::from_bytes(bytes, kind.content_type, kind.extension);
                Ok(MediaSource::Stream(stream))
            }
            MediaFile::Linked(link) => {
                let path = linked(&self.deck, link).ok_or(Problem::Missing)?;
                let path = resolve_safe_local_path(&path, Some(&self.workspace));
                let path = path.ok_or(Problem::Outside)?;
                let mut head = Vec::new();
                let file = std::fs::File::open(&path).map_err(|_| Problem::Missing)?;
                let is_file = file.metadata().is_ok_and(|m| m.is_file());
                let read = file.take(HEAD).read_to_end(&mut head);
                if !is_file || read.is_err() {
                    return Err(Problem::Missing);
                }
                // A playlist would make the system open what it lists.
                probe(&head).ok_or(Problem::Unknown)?;
                Ok(MediaSource::File(path))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_player_that_fails_says_what_to_install() {
        // The messages of the players on Linux and Windows.
        for (message, problem) in [
            (
                "GStreamer runtime library libgstapp-1.0.so.0 is unavailable (install)",
                Problem::NoPlayer,
            ),
            (
                "GStreamer element 'playbin3' is not installed; install",
                Problem::NoPlayer,
            ),
            (
                "Media Foundation isn't installed (a Windows N edition)",
                Problem::NoPlayer,
            ),
            (
                "Your setup lacks a part (missing GStreamer codec plugin; install)",
                Problem::NoDecoder,
            ),
            ("Could not demultiplex stream.", Problem::Unplayable),
        ] {
            assert_eq!(Problem::of_failure(message), problem, "{message}");
        }
    }

    #[test]
    fn links_become_paths_beside_the_presentation() {
        let folder = std::env::temp_dir().join("Talks");
        let deck = folder.join("Plan.pptx");
        let deck = deck.to_str().unwrap();
        let path = |parts: &[&str]| {
            let path = parts.iter().fold(folder.clone(), |at, part| at.join(part));
            path.to_str().map(str::to_owned)
        };
        assert_eq!(linked(deck, "a%20b.mp4"), path(&["a b.mp4"]));
        assert_eq!(linked(deck, "media/clip.mp4"), path(&["media", "clip.mp4"]));
        let own = Url::from_file_path(folder.join("c.mp4")).unwrap();
        assert_eq!(linked(deck, own.as_str()), path(&["c.mp4"]));
        for link in [
            "https://example.com/a.mp4",
            "data:video/mp4,1",
            "ftp://a/b.mp4",
        ] {
            assert_eq!(linked(deck, link), None, "{link}");
        }
    }

    #[test]
    fn linked_files_stay_inside_the_workspace_and_must_be_media() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("work");
        std::fs::create_dir(&root).unwrap();
        let sound = super::super::tests::sound(1.0);
        std::fs::write(root.join("in.wav"), &sound).unwrap();
        std::fs::write(home.path().join("out.wav"), &sound).unwrap();
        std::fs::write(root.join("list.mp4"), "#EXTM3U\nhttps://example.com/a.ts\n").unwrap();
        let deck_path = root.join("Plan.pptx");
        let place = Place::new(root.to_str().unwrap(), deck_path.to_str().unwrap());
        let spec = serde_json::json!({ "slides": [{ "title": "Plan" }] });
        let (deck, _) =
            cowork_office::slides::create(spec.as_object().unwrap(), &Default::default()).unwrap();
        let find = |file: MediaFile| {
            let media = super::super::tests::media(file);
            place.find(&deck, &media).map(|_| ())
        };
        let link = |name: &str| find(MediaFile::Linked(name.into()));
        assert_eq!(link("in.wav"), Ok(()));
        assert_eq!(link("../out.wav"), Err(Problem::Outside));
        assert_eq!(link("list.mp4"), Err(Problem::Unknown));
        assert!(matches!(
            link("none.wav"),
            Err(Problem::Missing | Problem::Outside)
        ));
        let online = "https://example.com/a.mp4".to_owned();
        assert_eq!(
            find(MediaFile::Online(online.clone())),
            Err(Problem::Online(online))
        );
    }
}
