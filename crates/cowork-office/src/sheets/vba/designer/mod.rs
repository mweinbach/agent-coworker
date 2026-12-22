//! Forms: the windows that macros show, as the VBA editor saves them.
//!
//! A project has a storage for each form, next to the one with the code. [MS-OFORMS] describes
//! what is in there.

mod area;
mod block;
mod frame_text;
mod leaf;
mod model;
mod write;

use area::Reader;

use super::project::Parts;

pub use model::{
    Choice, CommandButton, Control, ControlKind, Font, Form, List, ListStyle, Look, MatchEntry,
    MultiPage, MultiSelect, OleColor, Orientation, Page, Picture, PictureAlign, PictureFit,
    PictureFormat, PicturePosition, PictureSizeMode, REF_EDIT, Range, ScrollBars, ShowDropButton,
    SpecialEffect, StartUpPosition, Surface, Tab, TabLook, TabSide, TabStrip, TabStyle, TextAlign,
    TextBox,
};

pub(super) use write::write_form;

const MAX_FORMS: usize = 500;
const FRAME_TEXT: &str = "\u{3}VBFrame";

/// The forms of a project on its own, such as the content of `xl/vbaProject.bin`. A form that
/// cannot be read has an error in place of its controls.
pub fn read_forms(project: &[u8]) -> Result<Vec<Form>, String> {
    let Some(parts) = Parts::read(project)? else {
        return Ok(Vec::new());
    };
    let storage = &parts.storage;
    let has_form = |name: &&str| {
        let has = |stream: &str| storage.stream(&format!("{name}/{stream}")).is_some();
        has("f") || has(FRAME_TEXT)
    };
    let storages = storage.storages().filter(has_form).take(MAX_FORMS);
    let mut reader = Reader::new(storage, parts.dir.encoding);
    Ok(storages
        .map(|name| {
            let mut form = Form::new(name);
            if let Err(error) = read_form(&mut reader, name, &mut form) {
                form.controls.clear();
                form.error = Some(error.to_owned());
            }
            form
        })
        .collect())
}

fn read_form(reader: &mut Reader, storage: &str, form: &mut Form) -> block::Result<()> {
    let text = reader
        .text(&format!("{storage}/{FRAME_TEXT}"))
        .unwrap_or_default();
    // The name and the caption are useful even when the rest cannot be read.
    frame_text::read(&text, form);
    let area = reader.area(storage, 0)?;
    form.width = area.width;
    form.height = area.height;
    form.is_enabled = area.is_enabled;
    form.caption = area.caption;
    form.look = area.look;
    form.surface = area.surface;
    form.controls = area.controls.into_iter().map(|(_, c)| c).collect();
    // The text has the last word on what both of them have.
    frame_text::read(&text, form);
    Ok(())
}
