//! Video and sound.

use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use super::shapes::frame;
use super::{Args, Editor};
use crate::render::{
    Color, Fill, Op, Page, PathBuilder, RasterOptions, Rect, encode_png, rasterize,
};
use crate::slides::motion::captions::{NewCaptions, captions};
use crate::slides::motion::media::{
    MAX_BOOKMARKS, MediaWish, add_new_form, has_new_form, mark, new_form_mut,
};
use crate::slides::motion::probe::{Probe, probe};
use crate::slides::motion::sound::{NewSound, STOP};
use crate::slides::motion::{Bookmark, Media, MediaFile, MediaStart};
use crate::slides::package::REL_BASE;
use crate::slides::xml::escape;

/// The link that newer programs use beside the older one.
const MEDIA_LINK: &str = "http://schemas.microsoft.com/office/2007/relationships/media";
const TRACK_LINK: &str = "http://schemas.microsoft.com/office/2017/04/relationships/track";
/// The side of the picture that stands for a sound.
const ICON: f32 = 48.0;

/// The fields that both adding and changing media take.
/// The bookmarks that an edit lists, in the order in which they come.
fn read_bookmarks(args: &Args<'_>) -> Result<Option<Vec<Bookmark>>, String> {
    let Some(list) = args.list("bookmarks")? else {
        return Ok(None);
    };
    if list.len() > MAX_BOOKMARKS {
        return Err(format!(
            "A video or sound can have {MAX_BOOKMARKS} bookmarks."
        ));
    }
    let mut out: Vec<Bookmark> = Vec::new();
    for (i, value) in list.iter().enumerate() {
        let own = Args::of(value, "A bookmark")?;
        let name = own.text("name")?.map(str::trim).filter(|n| !n.is_empty());
        let name = name.map_or_else(|| format!("Bookmark {}", i + 1), str::to_owned);
        let at = own
            .size("time")?
            .ok_or("A bookmark needs a 'time' in seconds.")?;
        own.finish()?;
        if at > 86_400.0 {
            return Err("'time' is in seconds.".into());
        }
        if out.iter().any(|other| other.name == name) {
            return Err(format!("Two bookmarks have the name '{name}'."));
        }
        out.push(Bookmark { name, at });
    }
    out.sort_by(|a, b| a.at.total_cmp(&b.at));
    Ok(Some(out))
}

fn read_wish(args: &Args<'_>) -> Result<MediaWish, String> {
    let names = MediaStart::ALL.map(MediaStart::name);
    let start = args.choice("start", &names)?;
    let volume = args.size("volume")?;
    if volume.is_some_and(|v| v > 100.0) {
        return Err("'volume' must be from 0 to 100.".into());
    }
    let seconds = |name: &str| -> Result<Option<f32>, String> {
        let value = args.size(name)?;
        match value {
            Some(v) if v > 86_400.0 => Err(format!("'{name}' is in seconds.")),
            _ => Ok(value),
        }
    };
    Ok(MediaWish {
        start: MediaStart::ALL
            .into_iter()
            .find(|s| Some(s.name()) == start),
        volume: volume.map(|v| v / 100.0),
        is_muted: args.flag("muted")?,
        loops: args.flag("loop")?,
        hides_when_stopped: args.flag("hide_when_stopped")?,
        full_screen: args.flag("full_screen")?,
        rewinds: args.flag("rewind")?,
        across_slides: args.flag("across_slides")?,
        trim: (seconds("trim_start")?, seconds("trim_end")?),
        fade: (seconds("fade_in")?, seconds("fade_out")?),
        bookmarks: read_bookmarks(args)?,
        length: None,
    })
}

/// A picture for media that has none: a dark frame with a triangle, or a speaker.
fn stand_in(is_video: bool, (w, h): (f32, f32)) -> Result<Vec<u8>, String> {
    let scale = 640.0 / w.max(h);
    let (w, h) = if is_video {
        (w * scale, h * scale)
    } else {
        (128.0, 128.0)
    };
    let mut page = Page::new(w, h);
    let ink = Color::rgb(0x5b, 0x63, 0x70);
    page.background = if is_video {
        Color::rgb(0x1f, 0x23, 0x2a)
    } else {
        Color {
            a: 0,
            ..Color::WHITE
        }
    };
    let mut path = PathBuilder::new();
    if is_video {
        let (x, y, r) = (w / 2.0, h / 2.0, h.min(w) * 0.12);
        path.move_to(x - r * 0.7, y - r);
        path.line_to(x + r, y);
        path.line_to(x - r * 0.7, y + r);
    } else {
        for (i, (x, y)) in [
            (16.0, 48.0),
            (40.0, 48.0),
            (72.0, 20.0),
            (72.0, 108.0),
            (40.0, 80.0),
            (16.0, 80.0),
        ]
        .into_iter()
        .enumerate()
        {
            if i == 0 {
                path.move_to(x, y)
            } else {
                path.line_to(x, y)
            }
        }
        path.close();
        for x in [86.0, 102.0] {
            let half = x - 66.0;
            path.move_to(x, 64.0 - half);
            path.line_to(x + 7.0, 64.0 - half);
            path.line_to(x + 7.0, 64.0 + half);
            path.line_to(x, 64.0 + half);
            path.close();
        }
    }
    path.close();
    page.ops.extend(path.finish().map(|path| Op::Path {
        path,
        fill: Some(Fill::Solid(if is_video { Color::WHITE } else { ink })),
        even_odd: false,
        stroke: None,
    }));
    encode_png(&rasterize(
        &page,
        RasterOptions {
            scale: 1.0,
            max_side: 1280,
        },
    )?)
}

/// A link to a file beside the presentation, as an address.
fn file_link(path: &str) -> Result<String, String> {
    let path = path.trim().replace('\\', "/");
    let is_open = path.contains("://") || path.starts_with('/') || path.get(1..2) == Some(":");
    if path.is_empty() || is_open || path.chars().any(char::is_control) {
        return Err("'link' must be a file's path as seen from the presentation's folder. Web addresses can't be used.".into());
    }
    let mut out = String::new();
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    Ok(out)
}

/// What a linked file is by its name, since it may be too large to look into.
fn kind_of_name(path: &str) -> Result<bool, String> {
    let extension = path
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "mp4" | "m4v" | "mov" | "webm" | "wmv" | "avi" | "mpg" | "mpeg" => Ok(true),
        "mp3" | "m4a" | "wav" | "aac" | "aiff" | "aif" | "wma" => Ok(false),
        _ => Err("Link to a video or sound file, such as MP4, MOV, MP3, M4A, or WAV.".into()),
    }
}

impl Editor<'_> {
    pub(super) fn media_of(&self, part: &str, id: &str) -> Result<Media, String> {
        let own = self
            .deck
            .motion(part)?
            .media
            .into_iter()
            .find(|m| m.shape == id);
        own.ok_or_else(|| "This shape has no video or sound. Use add_media.".into())
    }

    /// Stores a file once. Returns its part.
    fn store_file(&mut self, bytes: &[u8], found: &Probe) -> Result<String, String> {
        let digest = data_encoding::HEXLOWER.encode(&Sha256::digest(bytes)[..12]);
        let target = format!("ppt/media/media-{digest}.{}", found.extension);
        if !self.deck.package.has(&target) {
            self.deck.package.put_bytes(&target, bytes.to_vec());
            self.deck
                .package
                .set_default_type(found.extension, found.content_type)?;
        }
        Ok(target)
    }

    /// What 'sound' of a transition or animation asks for on a slide.
    pub(super) fn wanted_sound(
        &mut self,
        args: &Args<'_>,
        part: &str,
    ) -> Result<Option<NewSound>, String> {
        let Some(path) = args.text("sound")? else {
            return Ok(None);
        };
        if path == "none" {
            return Ok(Some(NewSound::Silent));
        }
        if path == STOP {
            return Ok(Some(NewSound::Stop));
        }
        let bytes = self.files.get(path);
        let bytes = bytes.ok_or_else(|| format!("The file '{path}' was not found."))?;
        let found = probe(bytes).filter(|found| found.extension == "wav");
        let found = found.ok_or("PowerPoint takes only WAV files for the sound of a transition or animation. Convert the file, or use add_media.")?;
        let target = self.store_file(bytes, &found)?;
        let link = self.deck.package.relate(part, "audio", &target)?;
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        Ok(Some(NewSound::Play {
            link,
            name: name.to_owned(),
        }))
    }

    /// Stores a file and links to it in both ways that programs look for.
    fn store_media(
        &mut self,
        part: &str,
        bytes: &[u8],
        found: &Probe,
    ) -> Result<(String, String), String> {
        let target = self.store_file(bytes, found)?;
        let kind = if found.is_video { "video" } else { "audio" };
        let link = self.deck.package.relate(part, kind, &target)?;
        let media = self.deck.package.relate(part, MEDIA_LINK, &target)?;
        Ok((link, media))
    }

    pub(super) fn add_media(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let part = self.slide(args)?.1.part;
        let mut wish = read_wish(args)?;
        let (mut found, link, media) = match (args.text("path")?, args.text("link")?) {
            (Some(path), None) => {
                let bytes = self.files.get(path).ok_or_else(|| format!("The file '{path}' was not found."))?;
                let found = probe(bytes).ok_or("PowerPoint can't play this kind of file. Use MP4, MOV, M4V, M4A, MP3, or WAV.")?;
                let (link, media) = self.store_media(&part, bytes, &found)?;
                (found, link, ("embed", media))
            }
            (None, Some(path)) => {
                let is_video = kind_of_name(path)?;
                let found = Probe { is_video, extension: "", content_type: "", seconds: None, size: None };
                let kind = format!("{REL_BASE}{}", if is_video { "video" } else { "audio" });
                let address = file_link(path)?;
                let link = self.deck.package.relate_external(&part, &kind, &address)?;
                let media = self.deck.package.relate_external(&part, MEDIA_LINK, &address)?;
                (found, link, ("link", media))
            }
            _ => return Err("Give the video or sound file in 'path', or a file to leave outside of the presentation in 'link'.".into()),
        };
        // What the file says itself counts more.
        found.seconds = found.seconds.or(args.size("length")?);
        if let (Some(all), (start, end)) = (found.seconds, wish.trim)
            && start.unwrap_or(0.0) + end.unwrap_or(0.0) >= all
        {
            return Err(format!(
                "The file is only {all:.1} seconds long, so nothing would be left."
            ));
        }
        wish.length = found
            .seconds
            .map(|all| all - wish.trim.0.unwrap_or(0.0) - wish.trim.1.unwrap_or(0.0));
        let (page_w, page_h) = self.deck.size();
        let (width, height) = (args.size("width")?, args.size("height")?);
        let own = match found.size {
            Some(size) => size,
            None if found.is_video => (1280.0, 720.0),
            None => (ICON, ICON),
        };
        let ratio = own.0 / own.1;
        let (w, h) = match (width, height) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, w / ratio),
            (None, Some(h)) => (h * ratio, h),
            (None, None) if found.is_video => {
                let scale = (page_w * 0.6 / own.0).min(page_h * 0.6 / own.1);
                (own.0 * scale, own.1 * scale)
            }
            (None, None) => own,
        };
        let x = args.number("x")?.unwrap_or((page_w - w) / 2.0);
        let y = args.number("y")?.unwrap_or((page_h - h) / 2.0);
        let picture = match args.text("poster")? {
            Some(path) => self
                .files
                .get(path)
                .cloned()
                .ok_or_else(|| format!("The picture '{path}' was not found."))?,
            None => stand_in(found.is_video, (w.max(1.0), h.max(1.0)))?,
        };
        let (picture, _) = self.store_picture_bytes(picture)?;
        let picture = self.deck.package.relate(&part, "image", &picture)?;
        let id = self.free_id(&part)?;
        let name = if found.is_video { "Video" } else { "Sound" };
        let source = format!(
            r#"<p:pic><p:nvPicPr><p:cNvPr id="{id}" name="{name} {id}"><a:hlinkClick r:id="" action="ppaction://media"/></p:cNvPr><p:cNvPicPr><a:picLocks noChangeAspect="1"/></p:cNvPicPr><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed="{}"/><a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr>{}<a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:pic>"#,
            escape(&picture),
            frame(Rect::new(x, y, w, h))
        );
        let id = self.add_named(&part, &source, args)?;
        self.change(&part, &id, |shape| {
            mark(shape, found.is_video, &link, (media.0, &media.1))
        })?;
        self.write_media(&part, &id, &wish)?;
        self.set_captions(args, &part, &id)?;
        let mut out = self.placed(&part, &id)?;
        out["seconds"] = json!(found.seconds);
        Ok(out)
    }

    fn write_media(&mut self, part: &str, id: &str, wish: &MediaWish) -> Result<(), String> {
        if wish.changes_shape() {
            self.give_new_form(part, id)?;
            self.change(part, id, |shape| wish.write_shape(shape))?;
        }
        let timeline = self.timeline(part)?;
        let media = self.media_of(part, id)?;
        wish.write(self.root(part)?, &media, &timeline)
    }

    /// Adds the captions in one language, or takes all of them away.
    fn set_captions(&mut self, args: &Args<'_>, part: &str, id: &str) -> Result<(), String> {
        let (path, label) = (args.text("captions")?, args.text("captions_label")?);
        let language = args.text("captions_language")?;
        let Some(path) = path else {
            return match label.or(language) {
                Some(_) => Err("Give the file with the captions in 'captions'.".into()),
                None => Ok(()),
            };
        };
        self.give_new_form(part, id)?;
        let new = if path == "none" {
            NewCaptions::Remove
        } else {
            let bytes = self.files.get(path);
            let bytes = bytes.ok_or_else(|| format!("The file '{path}' was not found."))?;
            if captions(bytes).is_empty() {
                return Err("Captions must be a WebVTT file (.vtt) with at least one line.".into());
            }
            let label = label.or(language).unwrap_or("Captions");
            let digest = Sha256::digest([bytes.as_slice(), label.as_bytes()].concat());
            let name = data_encoding::HEXUPPER.encode(&digest[..16]);
            let target = format!("ppt/media/captions-{}.vtt", &name[..24]);
            self.deck.package.put_bytes(&target, bytes.clone());
            self.deck.package.set_default_type("vtt", "text/vtt")?;
            NewCaptions::Add {
                link: self.deck.package.relate(part, TRACK_LINK, &target)?,
                id: format!(
                    "{{{}-{}-{}-{}-{}}}",
                    &name[..8],
                    &name[8..12],
                    &name[12..16],
                    &name[16..20],
                    &name[20..]
                ),
                label: label.to_owned(),
                language: language.map(str::to_owned),
            }
        };
        let old = self.peek(part, id)?;
        self.change(part, id, |shape| new.write(new_form_mut(shape)?))?;
        self.drop_links(part, &old)
    }

    /// Older programs only say which file it is, and not which part of it plays.
    fn give_new_form(&mut self, part: &str, id: &str) -> Result<(), String> {
        if has_new_form(&self.peek(part, id)?) {
            return Ok(());
        }
        let (way, link) = match self.media_of(part, id)?.file {
            MediaFile::Inside(file) => {
                ("embed", self.deck.package.relate(part, MEDIA_LINK, &file)?)
            }
            MediaFile::Linked(address) | MediaFile::Online(address) => {
                let package = &mut self.deck.package;
                ("link", package.relate_external(part, MEDIA_LINK, &address)?)
            }
            MediaFile::Missing => return Err("The file of this video or sound is missing.".into()),
        };
        self.change(part, id, |shape| add_new_form(shape, way, &link))
    }

    /// Bookmarks that start animations have to stay.
    fn check_bookmarks(&self, part: &str, id: &str, new: &[Bookmark]) -> Result<(), String> {
        for trigger in self.timeline(part)?.triggers {
            if trigger.cause.shape == id
                && let Some(name) = trigger.cause.bookmark
                && !new.iter().any(|own| own.name == name)
            {
                return Err(format!(
                    "An animation starts at the bookmark '{name}'. Change what starts that animation first."
                ));
            }
        }
        Ok(())
    }

    pub(super) fn set_media(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (part, id) = self.shape(args)?;
        let media = self.media_of(&part, &id)?;
        let mut wish = read_wish(args)?;
        if wish.full_screen.is_some() && !media.is_video {
            return Err("Only a video can fill the screen.".into());
        }
        if let Some(new) = &wish.bookmarks {
            self.check_bookmarks(&part, &id, new)?;
        }
        if let MediaFile::Inside(file) = &media.file {
            let all = probe(&self.deck.package.bytes(file)?).and_then(|p| p.seconds);
            let (start, end) = (
                wish.trim.0.unwrap_or(media.trim.0),
                wish.trim.1.unwrap_or(media.trim.1),
            );
            if let Some(all) = all {
                if start + end >= all {
                    return Err(format!(
                        "The file is only {all:.1} seconds long, so nothing would be left."
                    ));
                }
                wish.length = Some(all - start - end);
            }
        }
        if let Some(path) = args.text("poster")? {
            let picture = self.files.get(path).cloned();
            let picture = picture.ok_or_else(|| format!("The picture '{path}' was not found."))?;
            let (target, _) = self.store_picture_bytes(picture)?;
            let link = self.deck.package.relate(&part, "image", &target)?;
            let old = self.peek(&part, &id)?;
            self.change(&part, &id, |shape| {
                let blip = shape
                    .path_mut(&["blipFill", "blip"])
                    .ok_or("This shape has no picture.")?;
                blip.set("r:embed", link.clone());
                Ok(())
            })?;
            self.drop_links(&part, &old)?;
        } else if args.get("captions").is_none()
            && wish
                == (MediaWish {
                    length: wish.length,
                    ..MediaWish::default()
                })
        {
            return Err("Give at least one setting, such as 'start', 'volume', or 'loop'.".into());
        }
        self.write_media(&part, &id, &wish)?;
        self.set_captions(args, &part, &id)?;
        Ok(json!({ "slide": self.slide_id(&part), "shape": id }))
    }
}
