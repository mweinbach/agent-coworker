//! Copying, cutting, and pasting charts and pictures.
//!
//! The copy itself stays in this process, because it can hold a whole chart with its pictures. The
//! system clipboard gets a picture of it for other apps, and a token that tells whether it is still
//! the latest.

use std::path::{Path, PathBuf};

use cowork_office::render::encode_png;
use cowork_office::sheets::edit::{DrawingClip, Which, link_address};
use cowork_office::sheets::model::FileKind;
use data_encoding::BASE64;
use rune::{ClipboardContent, ClipboardImage, ClipboardOffer, Tx};
use serde_json::{Value, json};
use uuid::Uuid;

use super::slide_chart::for_slide;
use super::{Change, SheetView, change, drawings, view, view_mut};
use crate::state::AppState;

pub(crate) const TOKEN: &str = "application/x-cowork-sheet-drawing";
/// Pixels for each point in the picture for other apps.
const SCALE: f64 = 2.0;
const MAX_SIDE: u32 = 2400;
/// How far a copy is from the drawing under it, in points.
const OFFSET: f64 = 12.0;
/// The files that can be pasted as pictures.
const PICTURES: [&str; 10] = [
    "png", "jpg", "jpeg", "gif", "bmp", "webp", "tif", "tiff", "emf", "wmf",
];
const MAX_FILES: usize = 20;

/// The last chart or picture that was copied. It outlives the editor, to be pasted into another
/// workbook.
pub(crate) struct Copied {
    token: String,
    file: PathBuf,
    /// The names of all sheets of that file.
    sheets: Vec<String>,
    /// How operations name the original, unless it was cut.
    original: Option<Value>,
    /// Missing for drawings that can only be pasted as a picture.
    clip: Option<DrawingClip>,
    /// The operation that makes the same chart on a slide.
    for_slide: Option<Value>,
}

/// The chart that was copied last, for a slide. None when something else was copied since then.
pub(crate) fn copied_chart(s: &AppState, token: Option<&[u8]>) -> Option<Value> {
    let copied = s.preview_ui.copied_drawing.as_ref()?;
    let is_latest = token == Some(copied.token.as_bytes());
    copied.for_slide.clone().filter(|_| is_latest)
}

/// Where the open workbook is on this computer.
fn path_of(s: &AppState) -> Option<PathBuf> {
    let v = view(s)?;
    let workspace = s.workspaces.iter().find(|w| w.id == v.workspace);
    let folder = workspace.map_or("", |w| w.path.as_str());
    Some(Path::new(folder).join(&v.path))
}

impl SheetView {
    fn clip(&self, op: &Value) -> Result<DrawingClip, String> {
        if self.book.kind != FileKind::Xlsx {
            return Err("Only a picture of this can be copied.".into());
        }
        let which = Which {
            sheet: self.index(),
            name: op["name"].as_str().unwrap_or_default(),
            nth: op["nth"].as_u64().map(|n| n as usize),
        };
        DrawingClip::read(self.file.bytes(), &self.book, &which)
    }

    /// Whether a drawing that was copied is still there.
    fn has(&self, original: &Value) -> bool {
        let (sheet, name) = (original["sheet"].as_str(), original["name"].as_str());
        let sheet = sheet.and_then(|s| self.book.sheet_index(s));
        let count = sheet.map_or(0, |i| {
            let drawings = self.book.sheets[i].drawings.iter();
            drawings.filter(|d| Some(d.name.as_str()) == name).count() as u64
        });
        original["nth"].as_u64().unwrap_or(1) <= count
    }

    /// Where something new goes: next to the chosen drawing, or else into the chosen cell. `step`
    /// counts the ones before it.
    fn new_place(&self, step: usize) -> (String, f64, f64) {
        let by = OFFSET * step as f64;
        match self.picked.as_ref().and_then(|p| self.frame(p.index)) {
            Some((x, y, ..)) => self.spot_at(x + OFFSET + by, y + OFFSET + by),
            None => {
                let (row, col) = self.cursor;
                let metrics = self.canvas.metrics();
                self.spot_at(metrics.x(col) + by, metrics.y(row) + by)
            }
        }
    }
}

/// Copies the chosen chart or picture. `is_cut` also removes it.
pub(super) fn copy(s: &mut AppState, is_cut: bool, tx: &mut Tx) {
    let file = path_of(s);
    let Some(v) = view_mut(s) else { return };
    let index = v.picked.as_ref().map(|p| p.index);
    let original = index.and_then(|i| v.drawing_op("copy_drawing", i));
    let (Some(index), Some(original), Some(file)) = (index, original, file) else {
        return;
    };
    let clip = v.clip(&original);
    let picture = v.canvas.draw_drawing(index, SCALE, MAX_SIDE);
    let picture = picture.and_then(|page| encode_png(&page));
    let picture = picture.ok().and_then(ClipboardImage::from_png);
    if let Err(message) = &clip
        && (is_cut || picture.is_none())
    {
        v.error = Some(message.clone());
        return;
    }
    v.error = None;
    v.copied = None;
    let chart = v.picked_drawing().and_then(drawings::chart_of);
    let for_slide = chart.and_then(|chart| for_slide(chart, &v.book));
    let token = Uuid::new_v4().to_string();
    let mut offer = ClipboardOffer::new().mime(TOKEN, token.as_bytes());
    if let Some(picture) = &picture {
        offer = offer.image(picture);
    }
    tx.copy_formats(offer);
    let copied = Copied {
        token,
        file,
        sheets: v.book.sheets.iter().map(|s| s.name.clone()).collect(),
        original: (!is_cut).then_some(original),
        clip: clip.ok(),
        for_slide,
    };
    s.preview_ui.copied_drawing = Some(copied);
    if is_cut {
        drawings::delete(s);
    }
}

/// Pastes what was copied last, here or in another app.
pub(super) fn paste(tx: &mut Tx) {
    tx.read_clipboard_format(TOKEN, |s: &mut AppState, token, tx| {
        if paste_own(s, token.as_deref()) {
            tx.settle();
            return;
        }
        tx.read_clipboard(|s: &mut AppState, content, tx| {
            super::paste(s, content, false);
            tx.settle();
        });
    });
}

/// Makes a change that adds one or more drawings.
fn add(s: &mut AppState, ops: Vec<Value>, note: Option<String>) {
    let add = Change {
        picks_new: true,
        note,
        ..Change::edit(ops)
    };
    change(s, add);
}

fn is_refused(s: &mut AppState) -> bool {
    let Some(v) = view_mut(s) else { return true };
    if v.is_text_file() {
        v.error = Some(
            "A text file cannot hold charts and pictures. Paste them into an Excel workbook."
                .into(),
        );
    }
    v.is_text_file()
}

/// Pastes the chart or picture that was copied here. False when something else was copied since
/// then, or when there is only a picture of it.
fn paste_own(s: &mut AppState, token: Option<&[u8]>) -> bool {
    let copied = s.preview_ui.copied_drawing.as_ref();
    let copied = copied.filter(|c| token == Some(c.token.as_bytes()));
    let (Some(copied), Some(v), Some(file)) = (copied, view(s), path_of(s)) else {
        return false;
    };
    let (at, dx, dy) = v.new_place(0);
    let place = v.full(&at);
    let is_same_file = copied.file == file;
    let original = copied.original.as_ref();
    let mut note = None;
    let op = if let Some(original) = original.filter(|o| is_same_file && v.has(o)) {
        let mut op = original.clone();
        op["to"] = json!(place);
        op["dx"] = json!(dx);
        op["dy"] = json!(dy);
        op
    } else {
        let Some(mut clip) = copied.clip.clone() else {
            return false;
        };
        if !is_same_file {
            let address = link_address(&copied.file, &file);
            clip = clip.from_file(&address, copied.sheets.clone());
            note = clip.has_formulas().then(|| {
                let name = copied.file.file_name().unwrap_or_default();
                format!(
                    "This chart shows the values from now. They stay linked to {}.",
                    name.to_string_lossy()
                )
            });
        }
        json!({"op": "paste_drawing", "at": place, "dx": dx, "dy": dy, "clip": clip})
    };
    if !is_refused(s) {
        add(s, vec![op], note);
    }
    true
}

/// Pastes pictures from another app or from files. False when there are none.
pub(super) fn paste_pictures(s: &mut AppState, content: &ClipboardContent) -> bool {
    let is_picture = |path: &&PathBuf| {
        let kind = path.extension().unwrap_or_default().to_string_lossy();
        PICTURES.contains(&kind.to_ascii_lowercase().as_str())
    };
    let files = content.files().iter().filter(is_picture);
    let mut pictures: Vec<Value> = files
        .map(|path| json!({"op": "add_picture", "path": path}))
        .collect();
    // Copied cells and text come with a picture of themselves.
    let is_empty = content.files().is_empty() && content.text().trim().is_empty();
    let image = content.image().filter(|_| pictures.is_empty() && is_empty);
    pictures.extend(
        image.map(|image| json!({"op": "add_picture", "data": BASE64.encode(image.png())})),
    );
    if pictures.is_empty() {
        return false;
    }
    if is_refused(s) {
        return true;
    }
    let note = (pictures.len() > MAX_FILES)
        .then(|| format!("Only the first {MAX_FILES} pictures were pasted."));
    pictures.truncate(MAX_FILES);
    let Some(v) = view(s) else { return true };
    for (step, op) in pictures.iter_mut().enumerate() {
        let (at, dx, dy) = v.new_place(step);
        op["at"] = json!(v.full(&at));
        op["dx"] = json!(dx);
        op["dy"] = json!(dy);
    }
    add(s, pictures, note);
    true
}

/// Puts a copy of the chosen drawing next to it.
pub(super) fn duplicate(s: &mut AppState) {
    let op = view(s).and_then(|v| v.drawing_op("copy_drawing", v.picked.as_ref()?.index));
    if let Some(op) = op {
        add(s, vec![op], None);
    }
}
