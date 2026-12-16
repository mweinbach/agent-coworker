//! A chat visualization is an immutable, workspace-local HTML document, structured chart, or
//! legacy PNG. Never interpret its ID as a URL, filename, or markup; the protocol derives the
//! only permissible relative path.

use std::cell::{OnceCell, RefCell};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use cowork_protocol::{
    VISUALIZATION_MAX_PIXELS, VISUALIZATION_MAX_PNG_BYTES, VISUALIZATION_MAX_SIDE,
};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use rune::{Color, El, Image, ImageCache, ImageLimits, col, el, text};
use sha2::{Digest, Sha256};

use crate::native::file_preview_read::{
    FileChangeVersion, file_change_version_from_meta, read_capped_file_preview,
};
use crate::theme::{ThemeTokens, layout};
use crate::views::base;

use super::attachments::shared_image_cache;

pub(super) const MARKER: &str = "[## visualization";

#[derive(Debug, PartialEq)]
pub(super) enum Segment<'a> {
    Markdown(&'a str),
    Reference(&'a str),
}

fn escaped(src: &str, pos: usize) -> bool {
    src.as_bytes()[..pos]
        .iter()
        .rev()
        .take_while(|&&b| b == b'\\')
        .count()
        % 2
        == 1
}

/// Only scan Markdown text events. In particular, code (including indented or quoted fences),
/// link destinations/labels, HTML, reference definitions and math never give a marker authority.
/// No parsing or allocation for ordinary messages. In a live tail, withhold the bytes of a
/// possible marker until it closes or ceases to match, rather than flashing a partial ID.
pub(super) fn split(src: &str, streaming: bool) -> Option<Vec<Segment<'_>>> {
    if !src.contains(MARKER)
        && !(streaming
            && src
                .rfind('[')
                .is_some_and(|i| MARKER.starts_with(&src[i..])))
    {
        return None;
    }

    let mut events = Parser::new_ext(src, Options::ENABLE_MATH)
        .into_offset_iter()
        .peekable();
    let mut out = Vec::new();
    let mut last = 0;
    let mut opaque = 0;
    let mut open_tick = false;
    let text_end = src.trim_end_matches([' ', '\t']).len();
    while let Some((event, range)) = events.next() {
        match event {
            Event::Start(
                Tag::CodeBlock(_) | Tag::HtmlBlock | Tag::Link { .. } | Tag::Image { .. },
            ) => opaque += 1,
            Event::End(TagEnd::CodeBlock | TagEnd::HtmlBlock | TagEnd::Link | TagEnd::Image) => {
                opaque -= 1
            }
            Event::End(TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item) => open_tick = false,
            Event::Text(_) if opaque == 0 && !open_tick => {
                // Pulldown can emit unmatched brackets as their own adjacent text events. Merge
                // offsets, not rendered strings: an escaped/entity-encoded marker remains literal.
                let mut end = range.end;
                while let Some((_, next)) = events.next_if(|(e, _)| matches!(e, Event::Text(_))) {
                    end = next.end;
                }
                if streaming && end == text_end {
                    end = src.len();
                }
                let mut pos = range.start;
                // An unmatched backtick is plain text to CommonMark until its closing delimiter
                // arrives. Don't briefly embed the example inside it while streaming.
                if streaming
                    && let Some(tick) = src[pos..end]
                        .match_indices('`')
                        .map(|(i, _)| pos + i)
                        .find(|&i| !escaped(src, i))
                {
                    end = tick;
                    open_tick = true;
                }
                while let Some(i) = src[pos..end].find('[') {
                    let start = pos + i;
                    pos = start + 1;
                    if escaped(src, start) {
                        continue;
                    }
                    let rest = &src[start..end];
                    let pending = streaming && end == src.len();
                    let (stop, id) = if let Some(arg) = rest.strip_prefix(MARKER) {
                        if let Some(body) = arg.strip_prefix(' ') {
                            match body.find(['[', ']', '\r', '\n']) {
                                Some(n) if body.as_bytes()[n] == b']' => {
                                    (end - body.len() + n + 1, Some(&body[..n]))
                                }
                                None if pending
                                    && body.len() <= 64
                                    && body.bytes().all(|b| {
                                        b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
                                    }) =>
                                {
                                    (end, None)
                                }
                                _ => continue,
                            }
                        } else if arg.starts_with(']') {
                            (start + MARKER.len() + 1, Some(""))
                        } else if pending && arg.is_empty() {
                            (end, None)
                        } else {
                            continue;
                        }
                    } else if pending && MARKER.starts_with(rest) {
                        (end, None)
                    } else {
                        continue;
                    };
                    if !src[last..start].trim().is_empty() {
                        out.push(Segment::Markdown(&src[last..start]));
                    }
                    if let Some(id) = id {
                        out.push(Segment::Reference(id));
                    }
                    last = stop;
                    pos = stop;
                }
            }
            _ => {}
        }
    }
    if last == 0 {
        return None;
    }
    if !src[last..].trim().is_empty() {
        out.push(Segment::Markdown(&src[last..]));
    }
    Some(out)
}

// The image cache holds weak handles; retain a bounded working set so a redraw doesn't reread,
// rehash or re-decode the PNG, and so an asynchronous decode isn't cancelled between frames.
struct CachedPreview {
    path: PathBuf,
    version: FileChangeVersion,
    chart: Option<Artifact>,
}

#[derive(Clone)]
enum Artifact {
    Image(Rc<Chart>),
    Interactive(Rc<cowork_protocol::chart::Chart>),
    Html(std::sync::Arc<super::html_view::HtmlArtifact>),
}

struct Chart {
    image: Image,
    size: [u32; 2],
    transparent: OnceCell<bool>,
}

impl Chart {
    // A white backing behind an opaque plot shows through the antialiasing
    // of its rounded corners. Check the decoded alpha once, without a copy.
    fn backing(&self) -> Option<Color> {
        self.transparent
            .get_or_init(|| {
                self.image
                    .with_mip(0, |_, _, pixels| {
                        pixels.as_chunks::<4>().0.iter().any(|p| p[3] != 255)
                    })
                    .unwrap_or(true)
            })
            .then_some(Color::WHITE)
    }
}

thread_local! {
    static PREVIEWS: RefCell<VecDeque<CachedPreview>> = const { RefCell::new(VecDeque::new()) };
}

const LIMITS: ImageLimits = ImageLimits::new()
    .with_max_side(VISUALIZATION_MAX_SIDE)
    .with_max_pixels(VISUALIZATION_MAX_PIXELS as _);

// IHDR is the first PNG chunk. Its bounded dimensions let us reserve the final layout while
// Rune decodes on a worker. The decoder still validates the whole file under the same limits.
fn chart_size(bytes: &[u8]) -> Option<[u32; 2]> {
    let header = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")?;
    let w = u32::from_be_bytes(header.get(..4)?.try_into().ok()?);
    let h = u32::from_be_bytes(header.get(4..8)?.try_into().ok()?);
    (w.min(h) > 0 && w.max(h) <= VISUALIZATION_MAX_SIDE && w * h <= VISUALIZATION_MAX_PIXELS)
        .then_some([w, h])
}

fn load(root: &Path, relative: &str, id: &str, cache: &ImageCache) -> Option<Artifact> {
    if !root.is_absolute() {
        return None;
    }
    let max_bytes = VISUALIZATION_MAX_PNG_BYTES.max(cowork_visualization::MAX_DOCUMENT_BYTES);
    // Resolve the trusted root, NOT the target. Passing the expected literal path to the native
    // loader rejects both file symlinks and replaced/symlinked visualization directories.
    let path = cowork_config::canonicalize_sync(root).join(relative);
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > max_bytes as u64 {
        return None;
    }
    let version = file_change_version_from_meta(&meta);
    PREVIEWS.with_borrow_mut(|entries| {
        if let Some(i) = entries.iter().position(|e| e.path == path) {
            let entry = entries.remove(i).expect("located entry");
            if entry.version == version {
                let chart = entry.chart.clone();
                entries.push_front(entry);
                return chart;
            }
        }
        let chart = read_capped_file_preview(&path, max_bytes, Some(&path))
            .ok()
            .and_then(|file| {
                if file.truncated || hex::encode(Sha256::digest(&file.bytes)) != id {
                    return None;
                }
                if relative.ends_with(".html") {
                    if !cowork_visualization::has_html_kind_marker(&file.bytes)
                        && let Some(data) =
                            cowork_protocol::chart::Chart::from_document(&file.bytes)
                    {
                        return Some(Artifact::Interactive(Rc::new(data)));
                    }
                    let doc = cowork_visualization::HtmlDocument::from_bytes(id, &file.bytes)?;
                    return Some(Artifact::Html(std::sync::Arc::new(
                        super::html_view::HtmlArtifact {
                            doc,
                            path: path.clone(),
                        },
                    )));
                }
                if file.bytes.len() > VISUALIZATION_MAX_PNG_BYTES {
                    return None;
                }
                let size = chart_size(&file.bytes)?;
                Some(Artifact::Image(Rc::new(Chart {
                    image: cache.load_scaled_with_limits(file.bytes, 800.0, 2.0, LIMITS),
                    size,
                    transparent: OnceCell::new(),
                })))
            });
        if entries.len() == 12 {
            entries.pop_back();
        }
        entries.push_front(CachedPreview {
            path,
            version,
            chart: chart.clone(),
        });
        chart
    })
}

fn chart_frame([w, h]: [u32; 2]) -> El {
    let ratio = w as f32 / h as f32;
    col()
        .w_full()
        .min_w(0.0)
        .max_w((w as f32).min(800.0).min(600.0 * ratio))
        .aspect_ratio(ratio)
        .radius(layout::RADIUS_LG)
        .clip_rounded(layout::RADIUS_LG)
}

pub(super) fn embed(
    t: &ThemeTokens,
    id: &str,
    workspace_path: Option<&str>,
    cache: Option<&ImageCache>,
    charts: &super::interactive_chart::Charts,
    key: &str,
) -> El {
    let note = |s: &'static str| {
        base::soft_well(
            t,
            text(s)
                .font(t.caption)
                .color(t.text_muted)
                .wrap()
                .padding(layout::SPACE_MD),
        )
    };
    let Some(relative_png) = cowork_protocol::visualization_path(id) else {
        return note("Invalid visualization ID.");
    };
    let Some(relative_html) = cowork_protocol::visualization_html_path(id) else {
        return note("Invalid visualization ID.");
    };
    let Some(root) = workspace_path else {
        return note("Visualization workspace unavailable.");
    };
    let image_cache = cache.unwrap_or_else(|| shared_image_cache());
    let root = Path::new(root);
    let artifact = load(root, &relative_html, id, image_cache)
        .or_else(|| load(root, &relative_png, id, image_cache));
    let chart = match artifact {
        Some(Artifact::Html(html)) => {
            return super::html_view::view(t, html, &format!("{key}:{id}"), charts, None);
        }
        Some(Artifact::Interactive(data)) => {
            return super::interactive_chart::view(t, data, &format!("{key}:{id}"), charts, None);
        }
        Some(Artifact::Image(image)) => image,
        None => return note("Visualization unavailable in this workspace."),
    };
    let image = &chart.image;
    if !image.is_ready() {
        if cache.is_some() {
            return chart_frame(chart.size)
                .role("image")
                .label("Loading visualization…")
                .fill(t.fill_soft)
                .data(image.clone());
        }
        // A headless snapshot has no decode waker.
        let _ = image.wait();
    }
    let Some(decoded) = image.size() else {
        return note("Visualization image could not be decoded.").data(image.clone());
    };
    let frame = chart_frame(decoded).child(
        el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .role("image")
            .label("Visualization")
            // The frame already enforces the exact ratio. Fitting again after pixel
            // snapping can expose a one-pixel white strip on either side in dark mode.
            .pixels(image.pixels()),
    );
    // SVG labels default to black on a transparent canvas. The export stays untouched.
    super::image_preview::expandable_with_backing(frame, image, "visualization", chart.backing())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::chat::markdown::{MarkdownHooks, desktop_markdown};
    use rune::{Cx, Env, Runtime, col};

    const ID: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn only_charts_with_transparency_need_a_white_backing() {
        for alpha in [255, 254, 0] {
            let image = shared_image_cache().rgba(2, 1, vec![0, 0, 0, 255, 0, 0, 0, alpha]);
            image.wait().unwrap();
            let chart = Chart {
                image,
                size: [2, 1],
                transparent: OnceCell::new(),
            };
            assert_eq!(chart.backing().is_some(), alpha < 255);
            assert_eq!(chart.transparent.get().copied(), Some(alpha < 255));
        }
    }

    #[test]
    fn pending_chart_geometry_is_bounded_to_valid_png_headers() {
        let header = |w: u32, h: u32| {
            let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            bytes.extend(w.to_be_bytes());
            bytes.extend(h.to_be_bytes());
            bytes
        };
        let valid = header(1600, 750);
        assert_eq!(chart_size(&valid), Some([1600, 750]));
        for end in 0..valid.len() {
            assert_eq!(chart_size(&valid[..end]), None);
        }
        for (w, h) in [(0, 200), (1, 1601), (1600, 751), (u32::MAX, u32::MAX)] {
            assert_eq!(chart_size(&header(w, h)), None);
        }
    }

    #[test]
    fn transparent_chart_keeps_its_slot_and_black_ink_on_white_in_dark_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("source.png");
        let mut rgba = vec![0u8; 400 * 200 * 4];
        for row in rgba.as_chunks_mut::<{ 400 * 4 }>().0 {
            for pixel in row[..200 * 4].as_chunks_mut::<4>().0 {
                pixel[3] = 255;
            }
        }
        rune::render::write_png(&file, 400, 200, &rgba).unwrap();
        let bytes = std::fs::read(&file).unwrap();
        let size = chart_size(&bytes).unwrap();
        let id = hex::encode(Sha256::digest(&bytes));
        std::fs::create_dir(tmp.path().join("visualizations")).unwrap();
        let path = tmp
            .path()
            .join(cowork_protocol::visualization_path(&id).unwrap());
        std::fs::rename(file, &path).unwrap();
        let mut rt = Runtime::new(
            (id, tmp.path().to_string_lossy().into_owned(), size),
            |s: &(String, String, [u32; 2]), _| {
                let (_, t) = crate::theme::build_kit(true, false, false);
                col().w_full().child(chart_frame(s.2).key("pending")).child(
                    embed(&t, &s.0, Some(&s.1), None, &Default::default(), "test").key("chart"),
                )
            },
            (300.0, 650.0),
            Env::new(true, 1.0),
        );
        for width in [300., 840., 301.] {
            rt.set_viewport((width, 650.0), 1.0);
            rt.frame(0.0);
            let pending = rt.presented("pending").unwrap().0;
            let decoded = rt.presented("chart").unwrap().0;
            assert_eq!(&pending[2..], &decoded[2..]);
            assert_eq!(decoded[2], width.min(400.0));
            assert_eq!(decoded[2], decoded[3] * 2.0);
        }
        let (w, h, pixels) = rt
            .capture_subtree_pixels("chart")
            .unwrap()
            .to_rgba()
            .unwrap();
        let sample = |x: u32| {
            let i = ((h / 2 * w + x) * 4) as usize;
            &pixels[i..i + 4]
        };
        assert_eq!(sample(0), &[0, 0, 0, 255]);
        assert_eq!(sample(w / 4), &[0, 0, 0, 255]);
        assert_eq!(sample(w * 3 / 4), &[255; 4]);
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }

    #[test]
    fn references_split_prose_in_order_without_touching_literal_examples() {
        let marker = format!("{MARKER} {ID}]");
        let literals = format!(
            "`{marker}`\n\n``four `\n{marker} ticks``\n\n> ~~~~markdown\n> {marker}\n> ~~~~\n\n    {marker}\n\n\\{marker}\n\n{marker}(manual)\n"
        );
        assert_eq!(split(&literals, false), None);
        let doc = format!("{marker}left{marker}right\n{literals}\n{marker}");
        let right = format!("right\n{literals}\n");
        assert_eq!(
            split(&doc, false).unwrap(),
            [
                Segment::Reference(ID),
                Segment::Markdown("left"),
                Segment::Reference(ID),
                Segment::Markdown(&right),
                Segment::Reference(ID)
            ]
        );
    }

    #[test]
    fn streaming_marker_remains_hidden_until_complete() {
        let marker = format!("{MARKER} {ID}]");
        for end in 1..marker.len() {
            let src = format!("Start {}", &marker[..end]);
            assert_eq!(split(&src, true).unwrap(), [Segment::Markdown("Start ")]);
            assert_eq!(split(&src, false), None);
        }
        assert_eq!(split(&marker, true).unwrap(), [Segment::Reference(ID)]);
        assert_eq!(split(&format!("an example: `{marker}"), true), None);
    }

    #[test]
    fn renders_workspace_png_at_its_ratio_and_explains_missing_or_invalid_references() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("source.png");
        rune::render::write_png(&file, 400, 200, &vec![200; 400 * 200 * 4]).unwrap();
        let id = hex::encode(Sha256::digest(std::fs::read(&file).unwrap()));
        std::fs::create_dir(tmp.path().join("visualizations")).unwrap();
        std::fs::rename(
            file,
            tmp.path()
                .join(cowork_protocol::visualization_path(&id).unwrap()),
        )
        .unwrap();
        let src = format!(
            "Before\n{MARKER} {id}]\nMiddle\n{MARKER} {ID}]\n{MARKER} ../source.png]\nAfter"
        );
        let mut rt = Runtime::new(
            (src, tmp.path().to_string_lossy().into_owned()),
            |s: &(String, String), _: &mut Cx<(String, String)>| {
                let (k, t) = crate::theme::build_kit(false, false, false);
                col().w_full().child(desktop_markdown(
                    &k,
                    &t,
                    &s.0,
                    "reply",
                    false,
                    false,
                    true,
                    Some("ws"),
                    Some(&s.1),
                    &[],
                    None,
                    MarkdownHooks::default(),
                ))
            },
            (250.0, 800.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let els = rt.elements();
        let pic = els
            .iter()
            .find(|e| e.role == "image" && e.label.as_deref() == Some("Visualization"))
            .expect("decoded workspace PNG");
        assert!(pic.rect[2] > 0.0 && pic.rect[2] <= 250.0);
        assert!((pic.rect[2] - 2.0 * pic.rect[3]).abs() < 1.0);
        let msgs: Vec<_> = els.iter().filter_map(|e| e.text.as_deref()).collect();
        for expected in [
            "Before",
            "Middle",
            "Visualization unavailable in this workspace.",
            "Invalid visualization ID.",
            "After",
        ] {
            assert!(msgs.contains(&expected), "{expected}: {msgs:?}");
        }
    }

    #[test]
    fn rejects_substituted_content_even_with_a_well_formed_id() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("visualizations")).unwrap();
        let relative = cowork_protocol::visualization_path(ID).unwrap();
        rune::render::write_png(&tmp.path().join(&relative), 1, 1, &[255; 4]).unwrap();
        assert!(load(tmp.path(), &relative, ID, shared_image_cache()).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn matching_png_in_a_symlinked_visualization_directory_is_not_authorized() {
        let ws = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let file = outside.path().join("source.png");
        rune::render::write_png(&file, 1, 1, &[255; 4]).unwrap();
        let id = hex::encode(Sha256::digest(std::fs::read(&file).unwrap()));
        std::fs::rename(file, outside.path().join(format!("{id}.png"))).unwrap();
        std::os::unix::fs::symlink(outside.path(), ws.path().join("visualizations")).unwrap();
        let rel = cowork_protocol::visualization_path(&id).unwrap();
        assert!(load(ws.path(), &rel, &id, shared_image_cache()).is_none());
    }
}
