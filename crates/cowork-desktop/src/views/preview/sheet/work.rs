//! The slow part of a change, which can run on another thread.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cowork_config::{cowork_home, env_map_from_process};
use cowork_office::sheets::edit::{CHANGE_MACROS, allow_macros, parse_ops};
use cowork_office::sheets::layout::SheetCanvas;
use cowork_office::sheets::older::fit_file_kind;
use cowork_office::sheets::session::OpenFile;
use cowork_office::spreadsheet_staging::{discard, stage};
use serde_json::{Value, json};

use super::history::Stored;
use super::{Macros, canvas_of, raw};
use crate::state::AppState;

/// How a change gets into the file.
pub(super) enum Save {
    Now,
    /// Not at all, because the file is saved as a whole later.
    Later,
    /// Like `Now`, for a file that has to be made to fit its name.
    Fitting,
}

/// Larger files are not sent to the server. It takes them from a folder instead.
const MAX_SENT_BYTES: usize = 1024 * 1024;
const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;

pub(super) enum Make {
    Edit(Vec<Value>),
    /// Opens an earlier state again.
    Restore(Stored),
}

pub(super) struct Work {
    pub file: OpenFile,
    pub name: String,
    pub make: Make,
    /// The sheet that is shown, and the name of the one to show afterwards.
    pub shown: usize,
    pub show: String,
    /// An earlier state, which the current one can share memory with.
    pub near: Stored,
    /// Whether the file is shown as text.
    pub is_raw: bool,
    pub macros: Option<Arc<Macros>>,
    pub save: Save,
    pub home: PathBuf,
}

/// A changed file, ready to be shown.
pub(super) struct Changed {
    pub file: OpenFile,
    pub canvas: SheetCanvas,
    pub before: Stored,
    pub raw: Option<raw::Lines>,
    pub macros: Option<Arc<Macros>>,
    /// The changes with the contents of the files that they name.
    pub ops: Vec<Value>,
    /// The operation that puts the whole file in place, when that is how it is saved.
    pub whole: Option<Value>,
}

pub(super) type Outcome = Result<Changed, String>;

impl Work {
    pub fn run(self) -> Outcome {
        let before = Stored::new(self.file.bytes(), &self.near);
        let (file, ops) = match self.make {
            Make::Edit(mut ops) => {
                load_files(&mut ops)?;
                let has_code = ops.iter().any(|op| op["op"] == CHANGE_MACROS);
                let mut old = self.file;
                if has_code && self.macros.is_none() && matches!(self.save, Save::Later) {
                    // The new file can have macros, although the older one has none.
                    let new = allow_macros(old.bytes())?;
                    old = OpenFile::new(new.into(), &self.name, old.book().clone());
                }
                let list = Value::Array(ops);
                let file = old.edit(&parse_ops(&list)?)?.file;
                let Value::Array(ops) = list else {
                    return Err("The change could not be made.".into());
                };
                (file, Some(ops))
            }
            Make::Restore(stored) => {
                let mut bytes = stored.bytes();
                if matches!(self.save, Save::Fitting)
                    && let Cow::Owned(new) = fit_file_kind(&bytes, &self.name)?
                {
                    bytes = new.into();
                }
                (OpenFile::read(bytes, &self.name)?, None)
            }
        };
        let bytes = file.bytes();
        // Undo can take back a change to the code.
        let is_code_new =
            (ops.as_ref()).is_none_or(|ops| ops.iter().any(|op| op["op"] == CHANGE_MACROS));
        let macros = if is_code_new {
            Macros::read(bytes)
        } else {
            self.macros
        };
        let is_whole = bytes.len() > MAX_SENT_BYTES || ops.as_ref().is_none_or(|ops| is_large(ops));
        let whole = match self.save {
            _ if !is_whole => None,
            Save::Later => None,
            Save::Now => Some(whole(bytes, &self.home)?),
            Save::Fitting => Some(whole(&fit_file_kind(bytes, &self.name)?, &self.home)?),
        };
        // The whole file has them, and those of a large paste take a lot of memory.
        let ops = ops.filter(|_| whole.is_none());
        let index = file.book().sheet_index(&self.show).unwrap_or(self.shown);
        Ok(Changed {
            canvas: canvas_of(&file, index),
            before,
            macros,
            ops: ops.unwrap_or_default(),
            raw: self.is_raw.then(|| raw::Lines::of(bytes)),
            whole,
            file,
        })
    }
}

/// The operation that makes these the contents of the file.
pub(super) fn whole(bytes: &[u8], home: &Path) -> Result<Value, String> {
    if bytes.len() <= MAX_SENT_BYTES {
        return Ok(json!({"type": "restore", "content": data_encoding::BASE64.encode(bytes)}));
    }
    let path = stage(home, bytes).map_err(|e| format!("The change could not be saved. {e}"))?;
    Ok(json!({"type": "replace", "path": path, "size": bytes.len()}))
}

/// Puts the pictures and the data for pivot tables into the operations that name their files.
fn load_files(ops: &mut [Value]) -> Result<(), String> {
    for op in ops.iter_mut() {
        let is_data = op["op"] == "refresh_pivot";
        if !is_data && op["op"] != "add_picture" {
            continue;
        }
        let Some(path) = op["path"].as_str().map(PathBuf::from) else {
            continue;
        };
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let size = std::fs::metadata(&path).map_or(0, |m| m.len());
        if size > MAX_FILE_BYTES {
            return Err(format!("{name} is over 50 MB, which is too large to use."));
        }
        let bytes = std::fs::read(&path).map_err(|e| format!("{name} could not be read. {e}"))?;
        op["data"] = json!(data_encoding::BASE64.encode(&bytes));
        if is_data {
            op["from_file"] = json!(name);
        }
        // Where the file is, is nobody else's business.
        op.as_object_mut().map(|op| op.remove("path"));
    }
    Ok(())
}

/// Whether operations are too large to send.
fn is_large(ops: &[Value]) -> bool {
    let mut left = Room(MAX_SENT_BYTES);
    serde_json::to_writer(&mut left, ops).is_err()
}

/// Takes some bytes and drops them, and fails when there are more.
struct Room(usize);

impl std::io::Write for Room {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let left = self.0.checked_sub(bytes.len());
        self.0 = left.ok_or(std::io::ErrorKind::StorageFull)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Whether an operation replaces the whole file, so that nothing before it counts.
pub(super) fn is_whole(op: &Value) -> bool {
    op["type"] == "restore" || op["type"] == "replace"
}

/// Removes the files that operations wanted to put in place.
pub(super) fn give_up(home: &Path, ops: &[Value]) {
    for path in ops.iter().filter_map(|op| op["path"].as_str()) {
        discard(home, Path::new(path));
    }
}

/// The folder that the server looks for prepared files in.
pub(super) fn home(s: &AppState) -> PathBuf {
    if s.scene_mode {
        // Pictures and tests leave the real folder alone.
        return std::env::temp_dir().join("cowork-scenes");
    }
    cowork_home(&env_map_from_process())
}

/// Runs work on its own thread. The result is missing when the work failed badly.
pub(super) fn spawn<T: Send + 'static>(
    wake: Arc<dyn Fn() + Send + Sync>,
    work: impl FnOnce() -> T + Send + 'static,
) -> std::sync::mpsc::Receiver<T> {
    let (send, result) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // The editor may have closed in the meantime.
        let _ = send.send(work());
        wake();
    });
    result
}
