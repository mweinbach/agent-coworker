//! Tells what kind of video or sound a file is, how long it takes, and how large its picture is.
//! Only headers are read. Playing is the platform's work.

/// Boxes looked at in one file, and how deep they nest.
const MAX_BOXES: usize = 10_000;
const MAX_DEPTH: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Probe {
    pub is_video: bool,
    pub extension: &'static str,
    pub content_type: &'static str,
    /// `None` when the file does not say.
    pub seconds: Option<f32>,
    /// Width and height in pixels.
    pub size: Option<(f32, f32)>,
}

fn kind(is_video: bool, extension: &'static str, content_type: &'static str) -> Probe {
    Probe {
        is_video,
        extension,
        content_type,
        seconds: None,
        size: None,
    }
}

fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*bytes.get(at..)?.first_chunk()?))
}

fn le32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}

/// Seconds, when they make sense.
fn time(units: f64, rate: f64) -> Option<f32> {
    let seconds = units / rate;
    (seconds.is_finite() && seconds > 0.0 && seconds < 1e6).then_some(seconds as f32)
}

/// Goes through the boxes of an MP4 or QuickTime file.
struct Boxes {
    left: usize,
    seconds: Option<f32>,
    size: Option<(f32, f32)>,
    has_video: bool,
}

impl Boxes {
    fn visit(&mut self, mut bytes: &[u8], depth: usize) {
        while let (Some(short), Some(name)) = (be32(bytes, 0), bytes.get(4..8)) {
            if self.left == 0 {
                return;
            }
            self.left -= 1;
            let (head, length) = match short {
                0 => (8, bytes.len()),
                1 => {
                    let Some(long) = bytes.get(8..16).and_then(|b| b.first_chunk()) else {
                        return;
                    };
                    (
                        16,
                        usize::try_from(u64::from_be_bytes(*long)).unwrap_or(usize::MAX),
                    )
                }
                n => (8, n as usize),
            };
            // A box that ends after the file is read as far as it goes.
            let Some(body) = bytes.get(head..length.min(bytes.len())) else {
                return;
            };
            match name {
                b"moov" | b"trak" | b"mdia" if depth < MAX_DEPTH => self.visit(body, depth + 1),
                b"mvhd" => {
                    let is_long = body.first() == Some(&1);
                    let rate = be32(body, if is_long { 20 } else { 12 });
                    let units = if is_long {
                        let high = be32(body, 24).map(|h| f64::from(h) * 4_294_967_296.0);
                        high.zip(be32(body, 28)).map(|(h, l)| h + f64::from(l))
                    } else {
                        be32(body, 16).map(f64::from)
                    };
                    self.seconds = units.zip(rate).and_then(|(u, r)| time(u, f64::from(r)));
                }
                b"tkhd" => {
                    // The size is at the end, after the matrix that turns the picture.
                    let at = body.len().checked_sub(8);
                    let read = |at| Some(be32(body, at)? as f32 / 65_536.0);
                    let turn = at.and_then(|at| be32(body, at.checked_sub(36)?));
                    let size = at.and_then(|at| read(at).zip(read(at + 4)));
                    if let Some((w, h)) = size.filter(|(w, h)| *w >= 1.0 && *h >= 1.0) {
                        // Phones film on their side and only say how to turn it.
                        self.size = Some(if turn == Some(0) { (h, w) } else { (w, h) });
                    }
                }
                b"hdlr" => self.has_video |= body.get(8..12) == Some(b"vide"),
                _ => {}
            }
            let Some(rest) = bytes.get(length.max(8)..) else {
                return;
            };
            bytes = rest;
        }
    }
}

fn mp4(bytes: &[u8]) -> Probe {
    let mut boxes = Boxes {
        left: MAX_BOXES,
        seconds: None,
        size: None,
        has_video: false,
    };
    boxes.visit(bytes, 0);
    let brand = bytes.get(8..12).unwrap_or_default();
    let own = match brand {
        b"M4A " | b"M4B " => kind(false, "m4a", "audio/mp4"),
        _ if !boxes.has_video && boxes.seconds.is_some() => kind(false, "m4a", "audio/mp4"),
        b"qt  " => kind(true, "mov", "video/quicktime"),
        b"M4V " => kind(true, "m4v", "video/x-m4v"),
        _ => kind(true, "mp4", "video/mp4"),
    };
    Probe {
        seconds: boxes.seconds,
        size: boxes.size.filter(|_| own.is_video),
        ..own
    }
}

fn wav(bytes: &[u8]) -> Probe {
    let own = kind(false, "wav", "audio/wav");
    let mut at = 12;
    let mut rate = None;
    for _ in 0..MAX_BOXES {
        let (Some(name), Some(length)) = (bytes.get(at..at + 4), le32(bytes, at + 4)) else {
            break;
        };
        match name {
            b"fmt " => rate = le32(bytes, at + 16),
            b"data" => {
                let length = (length as usize).min(bytes.len() - at - 8);
                let seconds = rate.and_then(|rate| time(length as f64, f64::from(rate)));
                return Probe { seconds, ..own };
            }
            _ => {}
        }
        // Parts start at even places.
        let Some(next) = (length as usize)
            .checked_add(8 + length as usize % 2)
            .and_then(|n| n.checked_add(at))
        else {
            break;
        };
        at = next;
    }
    own
}

/// The bits per second, rate, and samples per frame of an MP3 frame.
fn mp3_frame(head: u32) -> Option<(f64, f64, f64)> {
    const V1: [u16; 14] = [
        32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ];
    const V2: [u16; 14] = [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    if head >> 21 != 0x7ff || (head >> 17) & 3 != 1 {
        return None;
    }
    let version = (head >> 19) & 3;
    let is_first = version == 3;
    let bits = ((head >> 12) & 15) as usize;
    let table = if is_first { V1 } else { V2 };
    let bits = f64::from(*table.get(bits.checked_sub(1)?)?) * 1000.0;
    let rate = *[44_100.0, 48_000.0, 32_000.0].get(((head >> 10) & 3) as usize)?;
    let rate = match version {
        3 => rate,
        2 => rate / 2.0,
        0 => rate / 4.0,
        _ => return None,
    };
    Some((bits, rate, if is_first { 1152.0 } else { 576.0 }))
}

fn mp3(bytes: &[u8]) -> Option<Probe> {
    let mut at = 0;
    if bytes.starts_with(b"ID3") {
        let size = bytes
            .get(6..10)?
            .iter()
            .fold(0usize, |n, b| n << 7 | usize::from(b & 0x7f));
        at = size + 10;
    }
    // Players skip a little before the first frame, so some files have it.
    let tail = bytes.get(at..)?;
    let start = tail
        .windows(4)
        .take(4096)
        .position(|w| mp3_frame(u32::from_be_bytes([w[0], w[1], w[2], w[3]])).is_some())?;
    if at == 0 && start > 0 {
        return None;
    }
    let sound = &tail[start..];
    let (bits, rate, samples) = mp3_frame(be32(sound, 0)?)?;
    // Files with a changing rate say how many frames they have.
    let head = &sound[..sound.len().min(200)];
    let mark = head.windows(4).position(|w| w == b"Xing" || w == b"Info");
    let frames = mark.filter(|at| be32(head, at + 4).is_some_and(|flags| flags & 1 == 1));
    let frames = frames.and_then(|at| be32(head, at + 8));
    let seconds = match frames {
        Some(frames) => time(f64::from(frames) * samples, rate),
        None => time(sound.len() as f64 * 8.0, bits),
    };
    Some(Probe {
        seconds,
        ..kind(false, "mp3", "audio/mpeg")
    })
}

/// What a file is, or `None` when it is not video or sound that PowerPoint takes.
pub fn probe(bytes: &[u8]) -> Option<Probe> {
    let head = bytes.get(..12)?;
    match (&head[..4], &head[4..8], &head[8..12]) {
        (_, b"ftyp", _) => Some(mp4(bytes)),
        // Older QuickTime files start with what they hold.
        (_, b"moov" | b"mdat" | b"wide" | b"free" | b"skip", _) => {
            let own = mp4(bytes);
            let old = kind(true, "mov", "video/quicktime");
            Some(if own.is_video {
                Probe {
                    seconds: own.seconds,
                    size: own.size,
                    ..old
                }
            } else {
                own
            })
        }
        (b"RIFF", _, b"WAVE") => Some(wav(bytes)),
        (b"RIFF", _, b"AVI ") => Some(kind(true, "avi", "video/x-msvideo")),
        (b"FORM", _, b"AIFF" | b"AIFC") => Some(kind(false, "aiff", "audio/x-aiff")),
        ([0x30, 0x26, 0xb2, 0x75], ..) => Some(kind(true, "wmv", "video/x-ms-wmv")),
        ([0x1a, 0x45, 0xdf, 0xa3], ..) => Some(kind(true, "webm", "video/webm")),
        ([0xff, b, ..], ..) if b & 0xf6 == 0xf0 => Some(kind(false, "aac", "audio/aac")),
        _ => mp3(bytes),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = (body.len() as u32 + 8).to_be_bytes().to_vec();
        out.extend(name);
        out.extend(body);
        out
    }

    fn movie(brand: &[u8; 4], handler: &[u8; 4]) -> Vec<u8> {
        let mut head = vec![0; 12];
        head.extend(600u32.to_be_bytes());
        head.extend(1500u32.to_be_bytes());
        head.resize(100, 0);
        let mut track = vec![0; 84];
        track[40..44].copy_from_slice(&65_536u32.to_be_bytes());
        track[76..80].copy_from_slice(&(640u32 << 16).to_be_bytes());
        track[80..84].copy_from_slice(&(360u32 << 16).to_be_bytes());
        let mut kind = vec![0; 8];
        kind.extend(handler);
        kind.resize(24, 0);
        let media = part(b"mdia", &part(b"hdlr", &kind));
        let track = part(b"trak", &[part(b"tkhd", &track), media].concat());
        let mut brand = brand.to_vec();
        brand.extend([0; 4]);
        [
            part(b"ftyp", &brand),
            part(b"moov", &[part(b"mvhd", &head), track].concat()),
            part(b"mdat", &[1; 50]),
        ]
        .concat()
    }

    fn sound() -> Vec<u8> {
        let mut out = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        out.extend(16u32.to_le_bytes());
        out.extend([1, 0, 1, 0]);
        out.extend(8000u32.to_le_bytes());
        out.extend(16_000u32.to_le_bytes());
        out.extend([2, 0, 16, 0]);
        out.extend(b"data");
        out.extend(32_000u32.to_le_bytes());
        out.resize(out.len() + 32_000, 0);
        out
    }

    #[test]
    fn headers_tell_kind_length_and_size() {
        let video = probe(&movie(b"isom", b"vide")).unwrap();
        assert_eq!(
            (video.extension, video.seconds, video.size),
            ("mp4", Some(2.5), Some((640.0, 360.0)))
        );
        assert_eq!(probe(&movie(b"qt  ", b"vide")).unwrap().extension, "mov");
        let audio = probe(&movie(b"isom", b"soun")).unwrap();
        assert_eq!((audio.is_video, audio.extension), (false, "m4a"));
        assert_eq!(probe(&sound()).unwrap().seconds, Some(2.0));
        // 128 kbit/s for a second.
        let mut mp3 = vec![0xff, 0xfb, 0x90, 0x00];
        mp3.resize(16_000, 0);
        assert_eq!(probe(&mp3).unwrap().seconds, Some(1.0));
        assert_eq!(probe(b"\x89PNG and more bytes"), None);
        assert_eq!(probe(b"<!DOCTYPE html><html>"), None);
    }

    #[test]
    fn damaged_files_never_break() {
        let mut seed = 3u64;
        let mut random = || {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize
        };
        for good in [
            movie(b"isom", b"vide"),
            sound(),
            vec![0xff, 0xfb, 0x90, 0x00, 1, 2, 3, 4, 5, 6, 7, 8, 9],
        ] {
            for _ in 0..3000 {
                let mut bad = good.clone();
                for _ in 0..1 + random() % 12 {
                    let at = random() % bad.len().min(300);
                    bad[at] = [0, 1, 0xff, random() as u8][random() % 4];
                }
                bad.truncate(random() % (bad.len() + 1));
                let _ = probe(&bad);
            }
        }
    }
}
