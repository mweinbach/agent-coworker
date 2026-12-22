//! Embedded picture decoding and recoloring, with size limits.

use std::fmt;
use std::io::Cursor;

use image::ImageFormat;
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

use super::Color;

/// Pixels in one picture. A larger one is skipped rather than decoded.
const MAX_PIXELS: u64 = 64 * 1024 * 1024;

/// A decoded picture with straight (not premultiplied) alpha.
#[derive(Clone, PartialEq)]
pub struct ImageData {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl fmt::Debug for ImageData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ImageData({}x{})", self.width, self.height)
    }
}

fn check(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(format!(
            "The picture size {width}x{height} is not supported."
        ));
    }
    Ok(())
}

impl ImageData {
    /// Decodes a picture, chosen by content rather than file name: PNG, JPEG, GIF (first frame),
    /// BMP, WebP, or TIFF (first page).
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.starts_with(b"\x89PNG") {
            Self::decode_png(bytes)
        } else if bytes.starts_with(&[0xff, 0xd8]) {
            Self::decode_jpeg(bytes)
        } else if bytes.starts_with(b"GIF8") {
            Self::decode_other(bytes, ImageFormat::Gif)
        } else if bytes.starts_with(b"BM") {
            Self::decode_other(bytes, ImageFormat::Bmp)
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            Self::decode_other(bytes, ImageFormat::WebP)
        } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
            Self::decode_other(bytes, ImageFormat::Tiff)
        } else {
            Err("The picture format is not supported.".into())
        }
    }

    fn decode_other(bytes: &[u8], format: ImageFormat) -> Result<Self, String> {
        let reader = || image::ImageReader::with_format(Cursor::new(bytes), format);
        let (width, height) = reader().into_dimensions().map_err(|e| e.to_string())?;
        check(width, height)?;
        let mut reader = reader();
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(MAX_PIXELS * 8);
        reader.limits(limits);
        let rgba = reader.decode().map_err(|e| e.to_string())?.into_rgba8();
        Ok(Self {
            width: rgba.width(),
            height: rgba.height(),
            rgba: rgba.into_raw(),
        })
    }

    fn decode_png(bytes: &[u8]) -> Result<Self, String> {
        let mut decoder = png::Decoder::new(Cursor::new(bytes));
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
        let (width, height) = reader.info().size();
        check(width, height)?;
        let size = reader
            .output_buffer_size()
            .ok_or("The picture is too large.")?;
        let mut buf = vec![0; size];
        let frame = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
        buf.truncate(frame.buffer_size());
        let rgba = match frame.color_type {
            png::ColorType::Rgba => buf,
            png::ColorType::Rgb => opaque(&buf),
            png::ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
            png::ColorType::GrayscaleAlpha => buf
                .as_chunks::<2>()
                .0
                .iter()
                .flat_map(|p| [p[0], p[0], p[0], p[1]])
                .collect(),
            png::ColorType::Indexed => return Err("The picture palette is missing.".into()),
        };
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    fn decode_jpeg(bytes: &[u8]) -> Result<Self, String> {
        // Print-ready JPEGs convert to RGB but not straight to RGBA.
        let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
        let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
        decoder.decode_headers().map_err(|e| format!("{e:?}"))?;
        let (width, height) = decoder.dimensions().ok_or("The picture has no size.")?;
        let (width, height) = (width as u32, height as u32);
        check(width, height)?;
        let rgb = decoder.decode().map_err(|e| format!("{e:?}"))?;
        if rgb.len() as u64 != u64::from(width) * u64::from(height) * 3 {
            return Err("The picture's colors are not supported.".into());
        }
        Ok(Self {
            width,
            height,
            rgba: opaque(&rgb),
        })
    }

    /// The picture with every pixel's color changed. Alpha stays.
    pub fn recolored(&self, recolor: &Recolor) -> Self {
        let mut out = self.clone();
        for p in out.rgba.as_chunks_mut::<4>().0 {
            let [r, g, b] = recolor.apply([p[0], p[1], p[2]]);
            (p[0], p[1], p[2]) = (r, g, b);
        }
        out
    }

    /// The picture with pixels close to `color` made see-through, as Office does for "Set
    /// Transparent Color".
    pub fn without_color(&self, color: Color) -> Self {
        let mut out = self.clone();
        for p in out.rgba.as_chunks_mut::<4>().0 {
            let far = |a: u8, b: u8| a.abs_diff(b) > 4;
            if !(far(p[0], color.r) || far(p[1], color.g) || far(p[2], color.b)) {
                p[3] = 0;
            }
        }
        out
    }
}

fn opaque(rgb: &[u8]) -> Vec<u8> {
    rgb.as_chunks::<3>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2], 255])
        .collect()
}

/// A color change for a whole picture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Recolor {
    Grayscale,
    /// White where the picture is at least this bright (0 to 1), black elsewhere.
    BlackAndWhite(f32),
    /// Dark parts take the first color and light parts the second.
    Duotone(Color, Color),
    /// Both from -1 to 1, where 0 changes nothing.
    Luminance {
        brightness: f32,
        contrast: f32,
    },
}

impl Recolor {
    fn apply(self, rgb: [u8; 3]) -> [u8; 3] {
        let light = || {
            let [r, g, b] = rgb.map(f32::from);
            (r * 0.2126 + g * 0.7152 + b * 0.0722) / 255.0
        };
        let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        match self {
            Self::Grayscale => [byte(light()); 3],
            Self::BlackAndWhite(threshold) => [if light() >= threshold { 255 } else { 0 }; 3],
            Self::Duotone(dark, bright) => {
                let t = light();
                let mix =
                    |a: u8, b: u8| byte((f32::from(a) * (1.0 - t) + f32::from(b) * t) / 255.0);
                [
                    mix(dark.r, bright.r),
                    mix(dark.g, bright.g),
                    mix(dark.b, bright.b),
                ]
            }
            Self::Luminance {
                brightness,
                contrast,
            } => {
                let contrast = contrast.clamp(-1.0, 1.0);
                let gain = if contrast > 0.0 {
                    1.0 / (1.0 - contrast).max(0.004)
                } else {
                    1.0 + contrast
                };
                rgb.map(|c| byte((f32::from(c) / 255.0 - 0.5) * gain + 0.5 + brightness))
            }
        }
    }
}
