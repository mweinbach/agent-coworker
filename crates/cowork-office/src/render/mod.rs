//! Page drawing shared by the document, sheet, and slide renderers.
//!
//! A layout pass turns a file into [`Page`]s holding [`Op`]s in points (1/72 inch, y down). A
//! backend then draws them: [`rasterize`] produces pixels for previews and for models that can see
//! images, and [`write_pdf`] produces a file to share. Keep format knowledge out of this module and pixels out of the layout passes.
//!
//! - [`fonts`] finds a face for a family and falls back per character.
//! - [`text`] shapes, wraps, aligns, and draws paragraphs.
//! - [`image`] decodes and recolors embedded pictures.
//! - [`pattern`] makes the two-color Office fill patterns.
//! - [`symbols`] maps the letters of Symbol and Wingdings to Unicode.

mod bounds;
pub mod fonts;
pub mod image;
mod metafile;
pub mod pattern;
mod pdf;
mod pict;
mod raster;
mod svg;
pub mod symbols;
pub mod text;

use std::sync::Arc;

pub use bounds::{bounds, overlap};
pub use pdf::{PdfMetadata, write_pdf};
pub use raster::{RasterOptions, RasterPage, encode_png, rasterize};
pub use tiny_skia::{LineCap, LineJoin, Path, PathBuilder, Transform};

use self::image::ImageData;
use self::text::GlyphRun;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const BLACK: Self = Self::rgb(0, 0, 0);
    pub const WHITE: Self = Self::rgb(255, 255, 255);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// Parses `RRGGBB` or `AARRGGBB`, with or without `#`.
    pub fn from_hex(raw: &str) -> Option<Self> {
        let hex = raw.trim().trim_start_matches('#');
        if !hex.is_ascii() {
            return None;
        }
        let value = u32::from_str_radix(hex, 16).ok()?;
        let [a, r, g, b] = value.to_be_bytes();
        match hex.len() {
            6 => Some(Self::rgb(r, g, b)),
            8 => Some(Self { r, g, b, a }),
            _ => None,
        }
    }

    pub fn with_alpha(self, alpha: f32) -> Self {
        Self {
            a: (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
            ..self
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// The rectangle as a path, or `None` when it is empty or not finite.
    pub fn to_path(self) -> Option<Path> {
        tiny_skia::Rect::from_xywh(self.x, self.y, self.w, self.h).map(PathBuilder::from_rect)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GradientStop {
    /// 0 to 1.
    pub offset: f32,
    pub color: Color,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Fill {
    Solid(Color),
    /// Endpoints are in the same space as the path.
    Linear {
        from: (f32, f32),
        to: (f32, f32),
        stops: Vec<GradientStop>,
    },
    Radial {
        center: (f32, f32),
        radius: f32,
        stops: Vec<GradientStop>,
    },
    /// A repeated picture. [`pattern::fill`] makes the two-color Office patterns.
    Tile {
        image: Arc<ImageData>,
        /// One copy of the picture. The others line up with it.
        tile: Rect,
        /// Blends pixels when scaled. Turn it off for patterns.
        smooth: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stroke {
    pub color: Color,
    pub width: f32,
    /// On and off lengths in points. Empty for a solid line.
    pub dash: Vec<f32>,
    pub cap: LineCap,
    pub join: LineJoin,
}

impl Stroke {
    pub fn solid(color: Color, width: f32) -> Self {
        Self {
            color,
            width,
            dash: Vec::new(),
            cap: LineCap::Butt,
            join: LineJoin::Miter,
        }
    }
}

/// One drawing step. Later steps paint over earlier ones.
#[derive(Debug, Clone)]
pub enum Op {
    Path {
        path: Path,
        fill: Option<Fill>,
        even_odd: bool,
        stroke: Option<Stroke>,
    },
    Glyphs(GlyphRun),
    Image {
        image: Arc<ImageData>,
        rect: Rect,
        /// The part of the picture to show, as fractions of its size.
        crop: Option<Rect>,
        opacity: f32,
    },
    Group {
        transform: Transform,
        clip: Option<Path>,
        opacity: f32,
        ops: Vec<Op>,
    },
    /// The outline of `ops` in one color, blurred. Put it before the ops it belongs to, which it
    /// does not draw. With no offset it makes a glow.
    Shadow {
        ops: Vec<Op>,
        color: Color,
        offset: (f32, f32),
        /// Points over which the edge fades.
        blur: f32,
    },
    /// A clickable area with a web address, or `#` and a [`Page::name`]. Draws nothing.
    Link {
        rect: Rect,
        url: String,
    },
}

impl Op {
    pub fn fill_rect(rect: Rect, color: Color) -> Option<Self> {
        Some(Self::Path {
            path: rect.to_path()?,
            fill: Some(Fill::Solid(color)),
            even_odd: false,
            stroke: None,
        })
    }

    pub fn line(from: (f32, f32), to: (f32, f32), stroke: Stroke) -> Option<Self> {
        let mut path = PathBuilder::new();
        path.move_to(from.0, from.1);
        path.line_to(to.0, to.1);
        Some(Self::Path {
            path: path.finish()?,
            fill: None,
            even_odd: false,
            stroke: Some(stroke),
        })
    }
}

/// One finished page, slide, or sheet image. Sizes are in points.
#[derive(Debug, Clone)]
pub struct Page {
    pub width: f32,
    pub height: f32,
    pub background: Color,
    pub ops: Vec<Op>,
    /// What links to this page name: a link to `#name` goes to the page with this name.
    pub name: Option<String>,
}

impl Page {
    pub fn new(width: f32, height: f32) -> Self {
        Self {
            width,
            height,
            background: Color::WHITE,
            ops: Vec::new(),
            name: None,
        }
    }

    /// The page's visible text in drawing order, for tests and search.
    pub fn text(&self) -> String {
        fn collect(ops: &[Op], out: &mut String) {
            for op in ops {
                match op {
                    Op::Glyphs(run) => {
                        if !out.is_empty() && !out.ends_with(char::is_whitespace) {
                            out.push(' ');
                        }
                        out.push_str(&run.text);
                    }
                    Op::Group { ops, .. } => collect(ops, out),
                    _ => {}
                }
            }
        }
        let mut out = String::new();
        collect(&self.ops, &mut out);
        out
    }
}

/// Which pages to lay out. Pages are counted from zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageSelection {
    pub first: usize,
    pub count: usize,
}

impl PageSelection {
    pub const ALL: Self = Self {
        first: 0,
        count: usize::MAX,
    };

    pub fn one(index: usize) -> Self {
        Self {
            first: index,
            count: 1,
        }
    }

    pub fn contains(self, index: usize) -> bool {
        index >= self.first && index - self.first < self.count
    }
}

/// A laid-out page and its place in the file.
#[derive(Debug, Clone)]
pub struct LaidOutPage {
    pub index: usize,
    /// Shown to people and models, such as `Slide 3` or `Budget, page 2`.
    pub label: String,
    pub page: Page,
}

/// The result of a format's layout pass.
#[derive(Debug, Clone, Default)]
pub struct LaidOut {
    pub pages: Vec<LaidOutPage>,
    /// Pages in the whole file, including those not selected.
    pub total: usize,
    /// What the drawing leaves out or replaces, in plain words.
    pub notes: Vec<String>,
}

#[cfg(test)]
mod tests;
