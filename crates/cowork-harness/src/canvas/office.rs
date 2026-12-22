//! Workspace IO for the native Word and PowerPoint editors. Keep package edits
//! on the blocking pool and share Canvas's path checks, locks and atomic writes.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use cowork_config::{ConfigError, with_file_lock_sync};
use cowork_office::slides::Deck;
use cowork_protocol::office::{OfficeContent, OfficeSaveParams, OfficeSnapshot};
use data_encoding::BASE64;
use serde::Serialize;

use super::{
    CONFLICT_MESSAGE, CanvasDocumentPersistenceService, CanvasOpError, OUTSIDE_WORKSPACE_MESSAGE,
    create_file_atomically, read_stable_bytes, replace_file_atomically,
    resolve_existing_workspace_file, resolve_new_workspace_file,
    revalidate_existing_workspace_file,
};
use crate::ooxml::docs::Docx;
use crate::ooxml::office_edit::{edit_office, read_office};
use crate::ooxml::{FileChangeVersion, MAX_OOXML_COMPRESSED_BYTES};

#[derive(Debug, Serialize)]
pub struct OfficeError {
    pub kind: &'static str,
    pub message: String,
}

impl OfficeError {
    fn new(kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    fn too_large() -> Self {
        Self::new("too_large", "This file is too large to edit in Cowork.")
    }
}

impl From<CanvasOpError> for OfficeError {
    fn from(error: CanvasOpError) -> Self {
        match error {
            CanvasOpError::OutsideWorkspace => {
                Self::new("outside_workspace", OUTSIDE_WORKSPACE_MESSAGE)
            }
            CanvasOpError::NotFound => Self::new("not_found", "The file or folder was not found."),
            CanvasOpError::Conflict => Self::new("conflict", CONFLICT_MESSAGE),
            CanvasOpError::AlreadyExists => Self::new(
                "conflict",
                "That file already exists. Choose a different name.",
            ),
            CanvasOpError::Io(message) => Self::new("write_error", message),
        }
    }
}

impl From<ConfigError> for OfficeError {
    fn from(error: ConfigError) -> Self {
        Self::new("write_error", error.to_string())
    }
}

/// A file that travels whole has to fit in one WebSocket frame as base64.
const MAX_INLINE_FILE_BYTES: usize = 28 * 1024 * 1024;

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn document_kind(path: &Path) -> Result<&'static str, OfficeError> {
    match extension(path).as_str() {
        "docx" | "docm" => Ok("word"),
        "pptx" | "pptm" | "ppsx" | "ppsm" | "potx" | "potm" => Ok("slides"),
        _ => Err(OfficeError::new(
            "unsupported_format",
            "Choose a .docx or .pptx file.",
        )),
    }
}

fn read_archive(root: &Path, path: &Path) -> Result<(Vec<u8>, FileChangeVersion), OfficeError> {
    revalidate_existing_workspace_file(root, path)?;
    if fs::symlink_metadata(path)
        .map_err(|_| CanvasOpError::NotFound)?
        .len()
        > MAX_OOXML_COMPRESSED_BYTES as u64
    {
        return Err(OfficeError::too_large());
    }
    let snapshot = read_stable_bytes(
        path,
        MAX_OOXML_COMPRESSED_BYTES,
        Some(MAX_OOXML_COMPRESSED_BYTES),
    )?;
    revalidate_existing_workspace_file(root, path)?;
    Ok(snapshot)
}

// Count encoded bytes without allocating another copy. Reserve room in the 40 MiB
// WebSocket frame for the path, version and envelope, even after JSON escaping.
const MAX_WIRE_BYTES: usize = 32 * 1024 * 1024;

struct WireBudget(usize);

impl Write for WireBudget {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(buf.len())
            .ok_or_else(|| io::Error::other("Office response exceeds the frame budget"))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn decode(bytes: &[u8], kind: &str) -> Result<OfficeContent, OfficeError> {
    if bytes.len() > MAX_OOXML_COMPRESSED_BYTES {
        return Err(OfficeError::too_large());
    }
    let content = read_office(bytes, kind).map_err(|m| OfficeError::new("parse_error", m))?;
    serde_json::to_writer(WireBudget(MAX_WIRE_BYTES), &content)
        .map_err(|_| OfficeError::too_large())?;
    Ok(content)
}

/// Opens the file to check it, and describes it for an editor that holds the whole file.
fn whole_file(bytes: &[u8], kind: &str) -> Result<OfficeContent, OfficeError> {
    let page_count = if kind == "slides" {
        Deck::open(bytes).and_then(|deck| Ok(deck.slides()?.len()))
    } else {
        Docx::open(bytes).map(|_| 1)
    };
    Ok(OfficeContent {
        kind: kind.to_owned(),
        page_count: page_count.map_err(|m| OfficeError::new("parse_error", m))?,
        blocks: Vec::new(),
    })
}

/// The file an editor sends back. One that cannot be opened must not replace one that can.
fn received_file(
    file: &str,
    kind: &str,
    destination: &Path,
    is_copy: bool,
) -> Result<(Vec<u8>, OfficeContent), OfficeError> {
    if file.len() / 4 * 3 > MAX_INLINE_FILE_BYTES {
        return Err(OfficeError::too_large());
    }
    let bytes = BASE64
        .decode(file.as_bytes())
        .map_err(|_| OfficeError::new("parse_error", "The edited file did not arrive whole."))?;
    let content = whole_file(&bytes, kind)?;
    if kind != "slides" {
        return Ok((bytes, content));
    }
    // A presentation gets the type that its name asks for.
    let named = Deck::open(&bytes).and_then(|mut deck| {
        deck.set_file_kind(&destination.to_string_lossy())?;
        deck.save()
    });
    match named {
        Ok(bytes) => Ok((bytes, content)),
        Err(message) if is_copy => Err(OfficeError::new("unsupported_format", message)),
        // A file that already had the wrong name keeps it.
        Err(_) => Ok((bytes, content)),
    }
}

pub fn open(
    cwd: &Path,
    requested_path: &str,
    include_file: bool,
) -> Result<OfficeSnapshot, OfficeError> {
    let (root, path) = resolve_existing_workspace_file(cwd, requested_path)?;
    let kind = document_kind(&path)?;
    let (bytes, version) = read_archive(&root, &path)?;
    let (content, file) = if include_file {
        if bytes.len() > MAX_INLINE_FILE_BYTES {
            return Err(OfficeError::too_large());
        }
        (whole_file(&bytes, kind)?, Some(BASE64.encode(&bytes)))
    } else {
        (decode(&bytes, kind)?, None)
    };
    Ok(OfficeSnapshot {
        ok: true,
        path: path.to_string_lossy().into_owned(),
        version,
        content,
        file,
    })
}

pub fn save(
    service: &CanvasDocumentPersistenceService,
    cwd: &Path,
    req: &OfficeSaveParams,
) -> Result<OfficeSnapshot, OfficeError> {
    let (root, source) = resolve_existing_workspace_file(cwd, &req.path)?;
    let kind = document_kind(&source)?;
    let has_blocks = !req.changes.is_empty() || req.slide_order.is_some();
    if req.file.is_some() && has_blocks {
        return Err(OfficeError::new(
            "unsupported_format",
            "Send either the edited file or a list of changes.",
        ));
    }
    let destination = match &req.save_as {
        Some(target) => {
            let (_, path) = resolve_new_workspace_file(&root, target)?;
            let same = match req.file {
                Some(_) if kind == "slides" => document_kind(&path)? == kind,
                _ => extension(&path) == extension(&source),
            };
            if !same {
                return Err(OfficeError::new(
                    "unsupported_format",
                    "Keep the original file extension when saving a copy.",
                ));
            }
            path
        }
        None => source.clone(),
    };

    let is_copy = req.save_as.is_some();
    let received = match &req.file {
        Some(file) => Some(received_file(file, kind, &destination, is_copy)?),
        None => None,
    };
    let unchanged = received.is_none() && !has_blocks;

    // Serialize competing writes through the same cross-process lock as text
    // documents. Save As uses a non-overwriting link for the destination.
    with_file_lock_sync(
        &source,
        || {
            let (original, base) = read_archive(&root, &source)?;
            if base.fingerprint != req.expected_file_version.fingerprint {
                return Err(CanvasOpError::Conflict.into());
            }
            // A failed edit or an oversized result must never replace a valid file.
            let (edited, content) = match received {
                Some(received) => received,
                None => {
                    let edited = if has_blocks {
                        edit_office(&original, kind, &req.changes, req.slide_order.as_deref())
                            .map_err(|message| OfficeError::new("parse_error", message))?
                    } else {
                        original
                    };
                    let content = decode(&edited, kind)?;
                    (edited, content)
                }
            };
            let version = match &req.save_as {
                Some(target) => {
                    revalidate_existing_workspace_file(&root, &source)?;
                    if super::read_file_revision(&source)?.fingerprint != base.fingerprint {
                        return Err(CanvasOpError::Conflict.into());
                    }
                    create_file_atomically(&root, target, &destination, &edited)?
                }
                None if unchanged => base,
                None => replace_file_atomically(&root, &source, &edited, &base)?,
            };
            Ok(OfficeSnapshot {
                ok: true,
                path: destination.to_string_lossy().into_owned(),
                version,
                content,
                file: None,
            })
        },
        service.lock_options(),
    )
}
