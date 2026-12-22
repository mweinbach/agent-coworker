//! The slow part of a change, which can run on another thread.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cowork_config::{cowork_home, env_map_from_process};
use cowork_office::sheets::edit::parse_ops;
use cowork_office::sheets::layout::SheetCanvas;
use cowork_office::sheets::session::OpenFile;
use cowork_office::spreadsheet_staging::{discard, stage};
use serde_json::{Value, json};

use super::history::Stored;
use super::{canvas_of, raw};
use crate::state::AppState;

/// Larger files are not sent to the server. It takes them from a folder instead.
const MAX_SENT_BYTES: usize = 1024 * 1024;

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
    pub home: PathBuf,
}

/// A changed file, ready to be shown.
pub(super) struct Changed {
    pub file: OpenFile,
    pub canvas: SheetCanvas,
    pub before: Stored,
    pub raw: Option<raw::Lines>,
    /// The operation that puts the whole file in place, when that is how it is saved.
    pub whole: Option<Value>,
}

pub(super) type Outcome = Result<Changed, String>;

impl Work {
    pub fn run(self) -> Outcome {
        let before = Stored::new(self.file.bytes(), &self.near);
        let is_restored = matches!(self.make, Make::Restore(_));
        let file = match self.make {
            Make::Edit(ops) => self.file.edit(&parse_ops(&Value::Array(ops))?)?.file,
            Make::Restore(stored) => OpenFile::read(stored.bytes(), &self.name)?,
        };
        let bytes = file.bytes();
        let whole = if bytes.len() > MAX_SENT_BYTES {
            let path = stage(&self.home, bytes)
                .map_err(|e| format!("The change could not be saved. {e}"))?;
            Some(json!({"type": "replace", "path": path, "size": bytes.len()}))
        } else {
            is_restored
                .then(|| json!({"type": "restore", "content": data_encoding::BASE64.encode(bytes)}))
        };
        let index = file.book().sheet_index(&self.show).unwrap_or(self.shown);
        Ok(Changed {
            canvas: canvas_of(&file, index),
            before,
            raw: self.is_raw.then(|| raw::Lines::of(bytes)),
            whole,
            file,
        })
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
