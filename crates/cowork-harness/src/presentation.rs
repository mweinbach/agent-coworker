//! Slide pictures for `cowork/workspace/presentation/preview`.
//!
//! Slides are drawn by `cowork_office::slides`. When a deck cannot be drawn, each slide's text is
//! shown instead.

use std::fs;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use cowork_office::render::{PageSelection, RasterOptions, encode_png, rasterize};
use cowork_office::slides::Slides;
use cowork_storage::safe_open::{open_no_follow, restore_blocking_mode, same_file_identity};
use cowork_storage::sha256_hex;
use data_encoding::BASE64;
use serde::{Deserialize, Serialize};

use crate::ooxml::{
    FileChangeVersion, OUTSIDE_WORKSPACE_MESSAGE, PptxExtractOptions, PptxSlide,
    WorkspacePathError, extract_pptx_snapshot_with_options, file_change_version_from_metadata,
    resolve_workspace_file_path,
};

pub const MAX_PRESENTATION_BYTES: u64 = 100 * 1024 * 1024;
pub const MAX_PRESENTATION_SLIDES: usize = 200;
pub const MAX_SLIDE_IMAGE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_TOTAL_IMAGE_BYTES: usize = 16 * 1024 * 1024;
pub const PREVIEW_TIMEOUT_MS: u64 = 25_000;
const PRESENTATION_EXTENSIONS: &[&str] = &[
    ".pptx", ".pptm", ".ppsx", ".ppsm", ".potx", ".potm", ".ppt", ".pps", ".pot",
];
const TIMED_OUT: &str = "Presentation preview timed out.";
pub const TEXT_PREVIEW_WARNING: &str = "Text-only preview: images, charts, layout, and original styling are not shown. Long slide text may be shortened.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PresentationSlide {
    pub slide_index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slide_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub png_base64: String,
    /// Video and sound, for play buttons over the picture.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media: Vec<PresentationMedia>,
}

/// Where a video or sound is, in thousandths of the slide.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PresentationMedia {
    pub shape_id: String,
    pub name: String,
    pub is_video: bool,
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

fn media_of(deck: &Slides, index: usize) -> Vec<PresentationMedia> {
    let part = |share: f32| (share * 1000.0).clamp(-10_000.0, 10_000.0) as i32;
    let spots = deck.media(index).into_iter();
    spots
        .map(|spot| PresentationMedia {
            shape_id: spot.shape,
            name: truncate_chars(&spot.name, 200),
            is_video: spot.is_video,
            left: part(spot.area.x),
            top: part(spot.area.y),
            width: part(spot.area.w),
            height: part(spot.area.h),
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PresentationPreviewErrorPayload {
    pub kind: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PresentationPreviewResult {
    Ok {
        ok: bool,
        dependencies: Vec<String>,
        path: String,
        slides: Vec<PresentationSlide>,
        version: FileChangeVersion,
        #[serde(rename = "renderingMode", skip_serializing_if = "Option::is_none")]
        rendering_mode: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        warnings: Option<Vec<String>>,
    },
    Err {
        ok: bool,
        error: PresentationPreviewErrorPayload,
    },
}

impl PresentationPreviewResult {
    pub fn err(kind: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Err {
            ok: false,
            error: PresentationPreviewErrorPayload {
                kind: kind.into(),
                message: message.into(),
            },
        }
    }
}

pub struct PresentationPreviewRequest<'a> {
    pub cwd: &'a Path,
    pub file_path: &'a str,
    pub timeout_ms: Option<u64>,
}

pub async fn preview_presentation_file(
    req: PresentationPreviewRequest<'_>,
) -> PresentationPreviewResult {
    let timeout = Duration::from_millis(req.timeout_ms.unwrap_or(PREVIEW_TIMEOUT_MS).max(1));
    let deadline = Instant::now() + timeout;

    let resolved = match resolve_workspace_file_path(req.cwd, req.file_path) {
        Ok(p) => p,
        Err(WorkspacePathError::OutsideWorkspace) => {
            return PresentationPreviewResult::err("compile_error", OUTSIDE_WORKSPACE_MESSAGE);
        }
        Err(WorkspacePathError::NotFound) => {
            return PresentationPreviewResult::err(
                "compile_error",
                "Spreadsheet file was not found.".replacen("Spreadsheet", "Presentation", 1),
            );
        }
        Err(WorkspacePathError::Io(m)) => {
            return PresentationPreviewResult::err("compile_error", m);
        }
    };

    let ext = resolved
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| format!(".{}", s.to_ascii_lowercase()))
        .unwrap_or_default();

    if !PRESENTATION_EXTENSIONS.contains(&ext.as_str()) {
        return PresentationPreviewResult::err(
            "unsupported_format",
            "Presentation preview supports exported PowerPoint decks (.pptx, .pptm, .ppsx, .potx, .ppt, .pps, or .pot). Export JavaScript slide sources first; opening a preview does not execute workspace code.",
        );
    }

    let read_path = resolved.clone();
    let (bytes, version) = match tokio::task::spawn_blocking(move || {
        let (bytes, mut version) = read_stable_presentation_bytes(&read_path)?;
        version.fingerprint = format!("sha256:{}", sha256_hex(&bytes));
        Ok::<_, String>((bytes, version))
    })
    .await
    {
        Ok(Ok(pair)) => pair,
        Ok(Err(msg)) => return PresentationPreviewResult::err("compile_error", msg),
        Err(e) => return PresentationPreviewResult::err("compile_error", e.to_string()),
    };

    let resolved_str = resolved.to_string_lossy().into_owned();
    let drawn = tokio::task::spawn_blocking(move || draw_or_describe(&bytes, deadline)).await;
    match drawn {
        Ok(Ok(preview)) => PresentationPreviewResult::Ok {
            ok: true,
            dependencies: vec![resolved_str.clone()],
            path: resolved_str,
            slides: preview.slides,
            version,
            rendering_mode: Some(preview.mode.to_owned()),
            warnings: Some(preview.warnings),
        },
        Ok(Err(message)) => {
            let kind = if message.contains("does not contain any slides") {
                "no_slides"
            } else {
                "compile_error"
            };
            PresentationPreviewResult::err(kind, message)
        }
        Err(e) => PresentationPreviewResult::err("compile_error", e.to_string()),
    }
}

struct Preview {
    slides: Vec<PresentationSlide>,
    mode: &'static str,
    warnings: Vec<String>,
}

fn draw_or_describe(bytes: &[u8], deadline: Instant) -> Result<Preview, String> {
    let error = match draw_slides(bytes, deadline) {
        Ok(preview) => return Ok(preview),
        Err(error) if Instant::now() >= deadline => return Err(error),
        Err(error) => error,
    };
    // A deck that cannot be drawn may still hold readable text.
    let options = PptxExtractOptions {
        max_slides: Some(MAX_PRESENTATION_SLIDES),
        include_media: false,
    };
    let snapshot =
        extract_pptx_snapshot_with_options(bytes, &options).map_err(|_| error.clone())?;
    Ok(Preview {
        slides: snapshot.slides.iter().map(render_text_slide).collect(),
        mode: "text",
        warnings: vec![
            format!("The slides could not be drawn: {error}"),
            TEXT_PREVIEW_WARNING.to_owned(),
        ],
    })
}

fn draw_slides(bytes: &[u8], deadline: Instant) -> Result<Preview, String> {
    let deck = Slides::open(bytes)?;
    let count = deck.len();
    if count == 0 {
        return Err("The presentation does not contain any slides.".into());
    }
    if count > MAX_PRESENTATION_SLIDES {
        return Err(format!(
            "The presentation has {count} slides. Previews show at most {MAX_PRESENTATION_SLIDES}."
        ));
    }
    let width = match count {
        0..=12 => 1600.0,
        13..=40 => 1280.0,
        _ => 960.0,
    };
    let jobs: Vec<(usize, f32)> = (0..count).map(|index| (index, width)).collect();
    let (mut pictures, mut warnings) = draw_pictures(&deck, &jobs, deadline)?;

    // Photos can make PNG files large. Draw the largest ones smaller until everything fits.
    for _ in 0..6 {
        let total: usize = pictures.iter().map(|p| p.png.len()).sum();
        if total <= MAX_TOTAL_IMAGE_BYTES
            && pictures
                .iter()
                .all(|p| p.png.len() <= MAX_SLIDE_IMAGE_BYTES)
        {
            break;
        }
        let mut share = MAX_SLIDE_IMAGE_BYTES;
        if total > MAX_TOTAL_IMAGE_BYTES {
            share = share.min(MAX_TOTAL_IMAGE_BYTES / count);
        }
        let jobs: Vec<(usize, f32)> = pictures
            .iter()
            .enumerate()
            .filter(|(_, picture)| picture.png.len() > share)
            .map(|(index, picture)| {
                let shrink = (share as f32 / picture.png.len() as f32).sqrt() * 0.95;
                (index, (picture.width * shrink).max(120.0))
            })
            .collect();
        let (smaller, _) = draw_pictures(&deck, &jobs, deadline)?;
        for ((index, _), picture) in jobs.into_iter().zip(smaller) {
            pictures[index] = picture;
        }
    }
    let total: usize = pictures.iter().map(|p| p.png.len()).sum();
    if total > MAX_TOTAL_IMAGE_BYTES {
        return Err("The slide pictures are too large to preview.".into());
    }

    warnings.sort();
    warnings.dedup();
    let slides = pictures
        .into_iter()
        .enumerate()
        .map(|(index, picture)| PresentationSlide {
            slide_index: index,
            slide_id: Some(deck.id(index).trim_start_matches('s').to_owned()),
            title: Some(
                deck.title(index)
                    .map(|title| truncate_chars(title.trim(), 200))
                    .filter(|title| !title.is_empty())
                    .unwrap_or_else(|| format!("Slide {}", index + 1)),
            ),
            png_base64: format!("data:image/png;base64,{}", BASE64.encode(&picture.png)),
            media: media_of(&deck, index),
        })
        .collect();
    Ok(Preview {
        slides,
        mode: "rendered",
        warnings,
    })
}

struct Picture {
    png: Vec<u8>,
    width: f32,
}

/// Draws slides at the given widths on several threads. Pictures come back in job order.
fn draw_pictures(
    deck: &Slides,
    jobs: &[(usize, f32)],
    deadline: Instant,
) -> Result<(Vec<Picture>, Vec<String>), String> {
    let workers = std::thread::available_parallelism()
        .map_or(2, usize::from)
        .clamp(1, 6)
        .min(jobs.len().max(1));
    let draw = |deck: &Slides, (index, width): (usize, f32)| {
        if Instant::now() >= deadline {
            return Err(TIMED_OUT.to_owned());
        }
        let laid_out = deck.layout(PageSelection {
            first: index,
            count: 1,
        })?;
        let page = &laid_out.pages.first().ok_or("A slide is missing.")?.page;
        let options = RasterOptions {
            scale: width / page.width.max(1.0),
            ..RasterOptions::default()
        };
        let png = encode_png(&rasterize(page, options)?)?;
        Ok((Picture { png, width }, laid_out.notes))
    };
    type Drawn = Result<(Picture, Vec<String>), String>;
    let results: Vec<Vec<Drawn>> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..workers)
            .map(|worker| {
                let deck = deck.clone();
                scope.spawn(move || {
                    let own = jobs.iter().skip(worker).step_by(workers);
                    own.map(|job| draw(&deck, *job)).collect::<Vec<_>>()
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|t| {
                t.join()
                    .unwrap_or_else(|_| vec![Err("A slide could not be drawn.".to_owned())])
            })
            .collect()
    });
    let mut pictures = Vec::with_capacity(jobs.len());
    let mut notes = Vec::new();
    let mut results: Vec<_> = results.into_iter().map(Vec::into_iter).collect();
    for job in 0..jobs.len() {
        let next = results[job % workers].next();
        let (picture, own) = next.ok_or("A slide could not be drawn.")??;
        pictures.push(picture);
        notes.extend(own);
    }
    Ok((pictures, notes))
}

fn read_stable_presentation_bytes(path: &Path) -> Result<(Vec<u8>, FileChangeVersion), String> {
    read_stable_presentation_bytes_with_limit(path, MAX_PRESENTATION_BYTES)
}

fn read_stable_presentation_bytes_with_limit(
    path: &Path,
    max_bytes: u64,
) -> Result<(Vec<u8>, FileChangeVersion), String> {
    const SIZE_OR_TYPE_ERR: &str =
        "Presentation exceeds the 100 MiB preview limit or is not a file.";
    let file = open_no_follow(path).map_err(|e| e.to_string())?;
    let before = file.metadata().map_err(|e| e.to_string())?;
    if !before.is_file() || before.len() > max_bytes {
        return Err(SIZE_OR_TYPE_ERR.to_owned());
    }
    restore_blocking_mode(&file);
    let mut bytes = Vec::with_capacity(
        usize::try_from(before.len())
            .unwrap_or(usize::MAX)
            .min(4 * 1024 * 1024),
    );
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > max_bytes {
        return Err(SIZE_OR_TYPE_ERR.to_owned());
    }
    let after = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if after.file_type().is_symlink()
        || !after.is_file()
        || after.len() != before.len()
        || after.len() != bytes.len() as u64
        || !same_file_identity(&before, &after)
    {
        return Err("File changed or was replaced while the preview was being read.".to_owned());
    }
    Ok((bytes, file_change_version_from_metadata(&after)))
}

pub fn render_text_slide(slide: &PptxSlide) -> PresentationSlide {
    let capped_text = truncate_chars(&slide.text, 10_000);
    let mut lines: Vec<String> = Vec::new();
    for word in capped_text.split_whitespace() {
        if let Some(last) = lines.last_mut() {
            if last.chars().count() + word.chars().count() < 88 {
                last.push(' ');
                last.push_str(word);
            } else {
                lines.push(word.to_owned());
            }
        } else {
            lines.push(word.to_owned());
        }
        if lines.len() > 18 {
            break;
        }
    }

    let truncated = lines.len() > 18 || slide.text.chars().count() > 10_000;
    let mut visible: Vec<String> = lines.into_iter().take(18).collect();
    if truncated && visible.len() == 18 {
        visible[17] = "… More slide text omitted".to_owned();
    }

    let tspans: String = visible
        .iter()
        .enumerate()
        .map(|(idx, line)| {
            let dy = if idx == 0 { 0 } else { 38 };
            format!(
                r#"<tspan x="80" dy="{dy}">{}</tspan>"#,
                escape_slide_svg(line)
            )
        })
        .collect();

    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1600 900"><rect width="1600" height="900" fill="white"/><text x="80" y="70" font-family="Arial,sans-serif" font-size="24" fill="#666">Slide {} · Text-only preview</text><text x="80" y="132" font-family="Arial,sans-serif" font-size="30" fill="#202124">{tspans}</text></svg>"##,
        slide.index + 1
    );

    let title = slide
        .shapes
        .iter()
        .find(|sh| !sh.text.trim().is_empty())
        .map(|sh| truncate_chars(&sh.text, 200))
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| format!("Slide {}", slide.index + 1));

    PresentationSlide {
        slide_index: slide.index,
        slide_id: Some(slide.id.clone()),
        title: Some(title),
        png_base64: format!(
            "data:image/svg+xml;base64,{}",
            BASE64.encode(svg.as_bytes())
        ),
        media: Vec::new(),
    }
}

fn escape_slide_svg(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        value.to_owned()
    } else {
        value.chars().take(max_chars).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_stable_presentation_bytes_enforces_limit_type_and_nofollow() {
        let dir = tempfile::tempdir().unwrap();
        let deck = dir.path().join("deck.pptx");
        fs::write(&deck, b"PK\x03\x04test").unwrap();

        let (bytes, _) = read_stable_presentation_bytes_with_limit(&deck, 8).unwrap();
        assert_eq!(bytes, b"PK\x03\x04test");

        assert!(read_stable_presentation_bytes_with_limit(&deck, 7).is_err());
        assert!(read_stable_presentation_bytes_with_limit(dir.path(), 1024).is_err());

        #[cfg(unix)]
        {
            let link = dir.path().join("link.pptx");
            std::os::unix::fs::symlink(&deck, &link).unwrap();
            assert!(read_stable_presentation_bytes_with_limit(&link, 1024).is_err());
        }
    }
}
