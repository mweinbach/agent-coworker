//! Workspace IO for the native Word and PowerPoint editors. Keep package edits
//! on the blocking pool and share Canvas's path checks, locks and atomic writes.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use cowork_config::{ConfigError, with_file_lock_sync};
use cowork_office::docs::is_convertible;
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

/// Word formats that the editor opens as a .docx, and that are never written back.
fn is_older_word(path: &Path) -> bool {
    matches!(extension(path).as_str(), "doc" | "rtf" | "odt")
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

/// Opens the file to check it, and describes it for an editor that holds the whole file. A file
/// that could not be saved after an edit is refused here, before anyone works on it. An older
/// Word format is made into a .docx by the editor, which also tells people what is left out.
fn whole_file(bytes: &[u8], kind: &str) -> Result<OfficeContent, OfficeError> {
    let page_count = if kind == "slides" {
        Deck::open(bytes).and_then(|deck| {
            deck.check_unsigned()?;
            Ok(deck.slides()?.len())
        })
    } else {
        Docx::open(bytes).and_then(|docx| docx.check_unsigned().map(|()| 1))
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
    let is_older = include_file && is_older_word(&path);
    let kind = if is_older {
        "word"
    } else {
        document_kind(&path)?
    };
    let (bytes, version) = read_archive(&root, &path)?;
    let (content, file) = if include_file {
        if bytes.len() > MAX_INLINE_FILE_BYTES {
            return Err(OfficeError::too_large());
        }
        let content = if is_older && is_convertible(&bytes) {
            OfficeContent {
                kind: kind.to_owned(),
                page_count: 1,
                blocks: Vec::new(),
            }
        } else {
            whole_file(&bytes, kind)?
        };
        (content, Some(BASE64.encode(&bytes)))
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

/// Where a copy goes. It keeps the type of the original, and never replaces a file.
fn copy_destination(
    cwd: &Path,
    target: &str,
    source: &Path,
    is_whole: bool,
) -> Result<(PathBuf, PathBuf), OfficeError> {
    let (root, path) = resolve_new_workspace_file(cwd, target)?;
    if is_whole && is_older_word(source) {
        if extension(&path) == "docx" {
            return Ok((root, path));
        }
        return Err(OfficeError::new(
            "unsupported_format",
            "Choose a name that ends in .docx.",
        ));
    }
    let kind = document_kind(source)?;
    let same = if is_whole && kind == "slides" {
        document_kind(&path)? == kind
    } else {
        extension(&path) == extension(source)
    };
    if !same {
        return Err(OfficeError::new(
            "unsupported_format",
            "Keep the original file extension when saving a copy.",
        ));
    }
    Ok((root, path))
}

/// Writes an edited file under a new name. The original is not needed, so this also works when it
/// has changed or is gone.
fn save_copy(
    cwd: &Path,
    source: &Path,
    target: &str,
    file: &str,
) -> Result<OfficeSnapshot, OfficeError> {
    let (root, destination) = copy_destination(cwd, target, source, true)?;
    let (bytes, content) = received_file(file, document_kind(&destination)?, &destination, true)?;
    let version = create_file_atomically(&root, target, &destination, &bytes)?;
    Ok(OfficeSnapshot {
        ok: true,
        path: destination.to_string_lossy().into_owned(),
        version,
        content,
        file: None,
    })
}

pub fn save(
    service: &CanvasDocumentPersistenceService,
    cwd: &Path,
    req: &OfficeSaveParams,
) -> Result<OfficeSnapshot, OfficeError> {
    let has_blocks = !req.changes.is_empty() || req.slide_order.is_some();
    if req.file.is_some() && has_blocks {
        return Err(OfficeError::new(
            "unsupported_format",
            "Send either the edited file or a list of changes.",
        ));
    }
    if let (Some(file), Some(target)) = (&req.file, &req.save_as) {
        return save_copy(cwd, Path::new(&req.path), target, file);
    }
    let (root, source) = resolve_existing_workspace_file(cwd, &req.path)?;
    if is_older_word(&source) {
        return Err(OfficeError::new(
            "unsupported_format",
            "This file stays as it is. Save your changes as a new .docx file.",
        ));
    }
    let kind = document_kind(&source)?;
    let destination = match &req.save_as {
        Some(target) => copy_destination(&root, target, &source, false)?.1,
        None => source.clone(),
    };

    let received = match &req.file {
        Some(file) => Some(received_file(file, kind, &destination, false)?),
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

#[cfg(test)]
mod tests {
    use cowork_office::docs::create::{NewDocument, create};
    use cowork_office::docs::edit::EditOptions;
    use cowork_office::slides;
    use serde_json::json;

    use super::*;

    /// A workspace with one file of each kind.
    fn workspace() -> (tempfile::TempDir, PathBuf, CanvasDocumentPersistenceService) {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("work");
        let home = dir.path().join("home");
        fs::create_dir_all(&cwd).unwrap();
        fs::create_dir_all(&home).unwrap();
        let word = NewDocument {
            markdown: Some("Words".into()),
            ..Default::default()
        };
        let word = create(&word, EditOptions::default()).unwrap().bytes;
        let deck = json!({"slides": [{"layout": "title", "title": "Plan"}]});
        let files = slides::Files::new();
        let (deck, _) = slides::create(deck.as_object().unwrap(), &files).unwrap();
        fs::write(cwd.join("a.docx"), word).unwrap();
        fs::write(cwd.join("a.pptx"), deck.save().unwrap()).unwrap();
        let service = CanvasDocumentPersistenceService::new(&home);
        (dir, cwd, service)
    }

    #[test]
    fn a_copy_of_an_edited_file_is_written_when_the_original_changed_or_is_gone() {
        for name in ["a.docx", "a.pptx"] {
            let (_dir, cwd, service) = workspace();
            let opened = open(&cwd, name, true).unwrap();
            let request = |save_as: Option<&str>| OfficeSaveParams {
                cwd: None,
                path: name.into(),
                expected_file_version: opened.version.clone(),
                changes: Vec::new(),
                slide_order: None,
                save_as: save_as.map(Into::into),
                file: opened.file.clone(),
            };
            let try_save = |target: Option<&str>| save(&service, &cwd, &request(target));
            let edited = fs::read(cwd.join(name)).unwrap();
            let (changed, gone) = (format!("changed-{name}"), format!("gone-{name}"));

            fs::write(cwd.join(name), b"other work").unwrap();
            assert_eq!(try_save(None).unwrap_err().kind, "conflict");
            let copy = try_save(Some(&changed)).unwrap();
            assert!(copy.path.ends_with(&changed));
            assert_eq!(fs::read(cwd.join(name)).unwrap(), b"other work");

            fs::remove_file(cwd.join(name)).unwrap();
            assert_eq!(try_save(None).unwrap_err().kind, "not_found");
            try_save(Some(&gone)).unwrap();
            // What is there already stays.
            fs::write(cwd.join(&gone), b"mine").unwrap();
            assert_eq!(try_save(Some(&gone)).unwrap_err().kind, "conflict");
            assert_eq!(fs::read(cwd.join(&gone)).unwrap(), b"mine");
            if name == "a.docx" {
                assert_eq!(fs::read(cwd.join(&changed)).unwrap(), edited);
            }
        }
    }

    #[test]
    fn an_older_word_file_is_saved_as_a_new_docx() {
        let (_dir, cwd, service) = workspace();
        let edited = BASE64.encode(&fs::read(cwd.join("a.docx")).unwrap());
        let source = br"{\rtf1 Words\par}";
        fs::write(cwd.join("Plan.rtf"), source).unwrap();
        let opened = open(&cwd, "Plan.rtf", true).unwrap();
        assert_eq!(opened.content.kind, "word");
        assert_eq!(opened.file, Some(BASE64.encode(source)));
        assert!(open(&cwd, "Plan.rtf", false).is_err());

        let save_to = |target: Option<&str>| {
            let request = OfficeSaveParams {
                cwd: None,
                path: "Plan.rtf".into(),
                expected_file_version: opened.version.clone(),
                changes: Vec::new(),
                slide_order: None,
                save_as: target.map(Into::into),
                file: Some(edited.clone()),
            };
            save(&service, &cwd, &request)
        };
        // Neither the old file nor another one under an old name gets the new contents.
        for target in [None, Some("Copy.rtf"), Some("Copy.doc"), Some("Copy.docm")] {
            assert_eq!(save_to(target).unwrap_err().kind, "unsupported_format");
        }
        assert!(
            save_to(Some("Plan.docx"))
                .unwrap()
                .path
                .ends_with("Plan.docx")
        );
        assert_eq!(save_to(Some("Plan.docx")).unwrap_err().kind, "conflict");
        assert_eq!(fs::read(cwd.join("Plan.rtf")).unwrap(), source);
        Docx::open(&fs::read(cwd.join("Plan.docx")).unwrap()).unwrap();

        fs::write(cwd.join("bad.doc"), b"not a document").unwrap();
        assert_eq!(open(&cwd, "bad.doc", true).unwrap_err().kind, "parse_error");
    }

    #[test]
    fn a_signed_file_is_refused_before_it_is_edited() {
        let (_dir, cwd, _) = workspace();
        for name in ["a.docx", "a.pptx"] {
            let path = cwd.join(name);
            let file = fs::OpenOptions::new().read(true).write(true).open(&path);
            let mut zip = zip::ZipWriter::new_append(file.unwrap()).unwrap();
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("_xmlsignatures/sig1.xml", options).unwrap();
            zip.write_all(b"<x/>").unwrap();
            zip.finish().unwrap();
            let error = open(&cwd, name, true).unwrap_err();
            assert!(error.message.contains("signed"), "{}", error.message);
            // It can still be read.
            open(&cwd, name, false).unwrap();
        }
    }
}
