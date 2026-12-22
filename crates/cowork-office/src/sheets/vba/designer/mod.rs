//! Forms: the windows that macros show, as the VBA editor saves them.

mod model;

pub use model::{
    Choice, CommandButton, Control, ControlKind, Font, Form, List, ListStyle, Look, MatchEntry,
    MultiPage, MultiSelect, OleColor, Orientation, Page, Picture, PictureAlign, PictureFit,
    PictureFormat, PicturePosition, PictureSizeMode, Range, ScrollBars, ShowDropButton,
    SpecialEffect, StartUpPosition, Surface, Tab, TabLook, TabSide, TabStrip, TabStyle, TextAlign,
    TextBox,
};
