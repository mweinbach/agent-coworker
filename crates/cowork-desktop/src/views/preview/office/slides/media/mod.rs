//! Video and sound on slides. Files that are not on this computer are never opened.

mod add;
mod clip;
mod find;
mod preview;

pub(super) use self::add::{
    Added, choose, choose_captions, choose_sound, is_media, poster, read, read_captions, read_sound,
};
pub(super) use self::clip::Clip;
pub(super) use self::find::{Film, Place, Problem};
pub(super) use self::preview::{Finding, Preview, clock, layer, tick};

#[cfg(test)]
pub(super) mod tests {
    use cowork_office::slides::{Media, MediaFile, MediaStart};

    /// A quiet WAV file.
    pub fn sound(seconds: f32) -> Vec<u8> {
        let rate = 8000u32;
        let data = (seconds * rate as f32) as u32 * 2;
        let mut out = b"RIFF".to_vec();
        out.extend((36 + data).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend([1, 0, 1, 0]);
        out.extend(rate.to_le_bytes());
        out.extend((rate * 2).to_le_bytes());
        out.extend([2, 0, 16, 0]);
        out.extend(b"data");
        out.extend(data.to_le_bytes());
        out.resize(out.len() + data as usize, 0);
        out
    }

    pub fn media(file: MediaFile) -> Media {
        Media {
            shape: "2".into(),
            is_video: false,
            file,
            start: MediaStart::OnClick,
            volume: 1.0,
            is_muted: false,
            loops: false,
            hides_when_stopped: false,
            full_screen: false,
            rewinds: false,
            slides: 1,
            trim: (0.0, 0.0),
            fade: (0.0, 0.0),
            bookmarks: Vec::new(),
            captions: Vec::new(),
            captions_on_slide: false,
        }
    }
}
