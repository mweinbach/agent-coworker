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

use std::path::Path;

use area::Reader;

use super::project::{self, Compound};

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
    let mut file = project::open(project)?;
    let Some(code) = project::find_storage(&mut file) else {
        return Ok(Vec::new());
    };
    let encoding = project::encoding(&mut file, &code)?;
    let entries = code.parent().and_then(|root| file.read_storage(root).ok());
    let storages: Vec<_> = entries
        .into_iter()
        .flatten()
        .filter(|entry| entry.is_storage())
        .map(|entry| (entry.name().to_owned(), entry.path().to_path_buf()))
        .collect();
    let has_form = |file: &Compound<'_>, path: &Path| {
        file.is_stream(path.join("f")) || file.is_stream(path.join(FRAME_TEXT))
    };
    let storages: Vec<_> = storages
        .into_iter()
        .filter(|(_, path)| has_form(&file, path))
        .take(MAX_FORMS)
        .collect();
    let mut reader = Reader::new(&mut file, encoding);
    Ok(storages
        .into_iter()
        .map(|(name, path)| {
            let mut form = Form::new(&name);
            if let Err(error) = read_form(&mut reader, &path, &mut form) {
                form.controls.clear();
                form.error = Some(error.to_owned());
            }
            form
        })
        .collect())
}

fn read_form(reader: &mut Reader, storage: &Path, form: &mut Form) -> block::Result<()> {
    let text = reader.text(&storage.join(FRAME_TEXT))?.unwrap_or_default();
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
