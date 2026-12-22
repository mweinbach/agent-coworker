//! Embedded picture decoding with size limits.

use std::fmt;

use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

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
    /// Decodes PNG or JPEG bytes, chosen by content rather than file name.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.starts_with(b"\x89PNG") {
            Self::decode_png(bytes)
        } else if bytes.starts_with(&[0xff, 0xd8]) {
            Self::decode_jpeg(bytes)
        } else {
            Err("The picture format is not supported.".into())
        }
    }

    fn decode_png(bytes: &[u8]) -> Result<Self, String> {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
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
            png::ColorType::Rgb => buf
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(|p| [p[0], p[1], p[2], 255])
                .collect(),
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
        let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
        let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
        decoder.decode_headers().map_err(|e| format!("{e:?}"))?;
        let (width, height) = decoder.dimensions().ok_or("The picture has no size.")?;
        let (width, height) = (width as u32, height as u32);
        check(width, height)?;
        let rgba = decoder.decode().map_err(|e| format!("{e:?}"))?;
        if rgba.len() as u64 != u64::from(width) * u64::from(height) * 4 {
            return Err("The picture's colors are not supported.".into());
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }
}
