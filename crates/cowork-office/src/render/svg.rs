//! SVG pictures, drawn at a bounded size and without reading any other file.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use resvg::usvg;

use super::RasterPage;
use super::encode_png;
use super::fonts::FontBook;
use super::image::{ImageData, vector_scale};

const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_NODES: u32 = 100_000;
/// Pixels in all pictures inside one SVG.
const MAX_INNER_PIXELS: u64 = 32 * 1024 * 1024;

pub(super) fn is_svg(bytes: &[u8]) -> bool {
    let start = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]);
    start
        .trim_start_matches('\u{feff}')
        .trim_start()
        .starts_with('<')
        && start.contains("<svg")
}

pub(super) fn decode(bytes: &[u8]) -> Result<ImageData, String> {
    if bytes.len() > MAX_BYTES {
        return Err("The SVG picture is too large.".into());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "The SVG picture is not UTF-8 text.")?;
    let parsing = usvg::roxmltree::ParsingOptions {
        // Entities can expand without bound. Declarations without them are harmless.
        allow_dtd: !text.contains("<!ENTITY"),
        nodes_limit: MAX_NODES,
        ..usvg::roxmltree::ParsingOptions::default()
    };
    let document = usvg::roxmltree::Document::parse_with_options(text, parsing)
        .map_err(|e| format!("The SVG picture could not be read: {e}"))?;
    let mut options = usvg::Options {
        font_family: "Arial".into(),
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: inner_pictures(),
            resolve_string: Box::new(|_, _| None),
        },
        ..usvg::Options::default()
    };
    if text.contains("<text") {
        options.fontdb = FontBook::shared().database();
    }
    let tree = usvg::Tree::from_xmltree(&document, &options)
        .map_err(|e| format!("The SVG picture could not be read: {e}"))?;
    let size = tree.size();
    let scale = vector_scale(size.width() * 0.75, size.height() * 0.75) * 0.75;
    let width = (size.width() * scale).round().max(1.0) as u32;
    let height = (size.height() * scale).round().max(1.0) as u32;
    let mut pixmap = tiny_skia::Pixmap::new(width, height).ok_or("The SVG picture has no size.")?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Ok(ImageData::from_pixmap(&pixmap))
}

/// Decodes pictures inside the SVG with this crate's limits instead of the library's.
fn inner_pictures() -> usvg::ImageHrefDataResolverFn<'static> {
    let left = AtomicU64::new(MAX_INNER_PIXELS);
    Box::new(move |_, data, _| {
        // An SVG in an SVG could repeat without end.
        if is_svg(&data) {
            return None;
        }
        let image = ImageData::decode(&data).ok()?;
        let pixels = u64::from(image.width) * u64::from(image.height);
        left.try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
            left.checked_sub(pixels)
        })
        .ok()?;
        let png = encode_png(&RasterPage {
            width: image.width,
            height: image.height,
            rgba: image.rgba,
        });
        Some(usvg::ImageKind::PNG(Arc::new(png.ok()?)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svg(body: &str) -> Vec<u8> {
        format!(
            r#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="20" height="10">{body}</svg>"#
        )
        .into_bytes()
    }

    #[test]
    fn small_pictures_are_enlarged_and_keep_transparency() {
        let image =
            ImageData::decode(&svg(r#"<rect width="10" height="10" fill="red"/>"#)).unwrap();
        assert_eq!((image.width, image.height), (512, 256));
        assert_eq!(image.rgba[..4], [255, 0, 0, 255]);
        assert_eq!(image.rgba[511 * 4 + 3], 0);
    }

    #[test]
    fn other_files_and_entities_are_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join("secret.png");
        let red = RasterPage {
            width: 1,
            height: 1,
            rgba: vec![255, 0, 0, 255],
        };
        let png = encode_png(&red).unwrap();
        std::fs::write(&secret, &png).unwrap();
        let picture = |href: &str| {
            let body = format!(
                r#"<image width="20" height="10" preserveAspectRatio="none" xlink:href="{href}"/>"#
            );
            ImageData::decode(&svg(&body)).unwrap().rgba[3]
        };
        assert_eq!(picture(secret.to_str().unwrap()), 0);
        let inline = format!(
            "data:image/png;base64,{}",
            data_encoding::BASE64.encode(&png)
        );
        assert_eq!(picture(&inline), 255);

        let bomb = br#"<!DOCTYPE svg [<!ENTITY a "aaaa">]><svg xmlns="http://www.w3.org/2000/svg" width="9" height="9"><text>&a;</text></svg>"#;
        assert!(ImageData::decode(bomb).is_err());
    }
}
