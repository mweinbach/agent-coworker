//! Writes Word documents from what the readers of other formats find.
//!
//! The readers for .doc, .rtf, and .odt share this: they fill in the plain structures of
//! [`props`], feed text to a [`Story`], and hand the results to [`Parts::build`]. Lengths are in
//! twips unless a name says otherwise.

mod drawing;
mod layers;
mod lists;
mod package;
mod props;
mod section;
mod shared;
mod story;
mod tables;

pub use self::drawing::{Anchor, Content, Drawing, Place, Position, Shape};
pub use self::layers::{para_beyond, para_over, text_beyond, text_over, usual};
pub use self::lists::{List, ListLevel, ListUse, number_format};
pub use self::package::{Comment, Macros, Media, Note, Parts, Properties, Style, StyleKind};
pub use self::props::{
    Border, Chars, Edges, Fonts, Frame, Paint, Para, Shade, Tab, highlight_name, shade_name,
};
pub use self::section::Section;
pub use self::shared::{
    across, bitmap_file, date, down, is_plain_field, placeable, preset, style_id,
};
pub use self::story::{Change, Finished, Look, Stamp, Story};
pub use self::tables::{Cell, FloatingTable, Row};
