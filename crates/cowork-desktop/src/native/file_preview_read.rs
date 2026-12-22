//! Capped, symlink-safe reader for workspace previews.

use std::fs::{self, File, Metadata, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use cowork_config::{FileLockOptions, canonicalize_sync, with_file_lock_sync};
pub use cowork_protocol::file_change::{
    FileChangeVersion, file_change_version_from_metadata as file_change_version_from_meta,
};

use super::validation::assert_path_within_roots;
use crate::state::{FilePreviewState, PreviewImage};
use crate::views::preview::{PresentationPreviewData, office::word::WordPreview, pdf::PdfPreview};

pub const DEFAULT_PREVIEW_MAX_BYTES: usize = 15 * 1024 * 1024;
/// Spreadsheets and documents draw only what is in view, so they can be as large as the engine
/// reads.
pub const OFFICE_MAX_BYTES: usize = cowork_office::MAX_OOXML_COMPRESSED_BYTES;
/// Scanned pages make long PDFs large.
pub const PDF_MAX_BYTES: usize = 256 * 1024 * 1024;

/// How much of a file is read for its preview.
pub fn preview_max_bytes(path: &Path) -> usize {
    match classify_file_preview_kind(path) {
        FilePreviewKind::Csv
        | FilePreviewKind::Xlsx
        | FilePreviewKind::Docx
        | FilePreviewKind::WordText => OFFICE_MAX_BYTES,
        FilePreviewKind::Pdf => PDF_MAX_BYTES,
        _ => DEFAULT_PREVIEW_MAX_BYTES,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilePreviewKind {
    Markdown,
    Text,
    Pdf,
    Image,
    Docx,
    /// A Word format that shows as text.
    WordText,
    Csv,
    Xlsx,
    Pptx,
    Unsupported,
    Unknown,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CappedFilePreview {
    pub path: PathBuf,
    pub bytes: Vec<u8>,
    pub truncated: bool,
    pub version: FileChangeVersion,
}

pub fn get_extension_lower(file_path: &Path) -> String {
    let base = file_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let Some(dot) = base.rfind('.') else {
        return String::new();
    };
    if dot == 0 || dot + 1 >= base.len() {
        return String::new();
    }
    base[dot..].to_ascii_lowercase()
}

pub fn classify_file_preview_kind(file_path: &Path) -> FilePreviewKind {
    let ext = get_extension_lower(file_path);
    match ext.as_str() {
        ".pdf" => FilePreviewKind::Pdf,
        ".md" | ".mdx" | ".markdown" => FilePreviewKind::Markdown,
        ".docx" | ".docm" => FilePreviewKind::Docx,
        ".doc" | ".odt" | ".rtf" => FilePreviewKind::WordText,
        ".csv" | ".tsv" => FilePreviewKind::Csv,
        ".xlsx" | ".xlsm" | ".xltx" | ".xltm" | ".xlam" | ".xlsb" | ".xls" | ".xla" | ".ods" => {
            FilePreviewKind::Xlsx
        }
        ".pptx" | ".pptm" | ".ppsx" | ".ppsm" | ".potx" | ".potm" | ".ppt" | ".pps" | ".odp" => {
            FilePreviewKind::Pptx
        }
        ".png" | ".jpg" | ".jpeg" | ".webp" | ".gif" | ".bmp" | ".ico" | ".avif" | ".svg" => {
            FilePreviewKind::Image
        }
        ".txt" | ".log" | ".json" | ".jsonc" | ".ts" | ".tsx" | ".js" | ".jsx" | ".mjs"
        | ".cjs" | ".css" | ".scss" | ".html" | ".htm" | ".xml" | ".yaml" | ".yml" | ".toml"
        | ".ini" | ".cfg" | ".env" | ".sh" | ".bash" | ".zsh" | ".ps1" | ".bat" | ".cmd"
        | ".sql" | ".graphql" | ".gql" | ".rs" | ".go" | ".py" | ".rb" | ".php" | ".java"
        | ".kt" | ".swift" | ".c" | ".h" | ".cpp" | ".hpp" | ".cs" | ".vue" | ".svelte" => {
            FilePreviewKind::Text
        }
        _ => FilePreviewKind::Unknown,
    }
}

fn needs_external_reader(kind: FilePreviewKind) -> bool {
    matches!(kind, FilePreviewKind::Pptx | FilePreviewKind::Unsupported)
}

pub fn mime_for_preview_kind(kind: FilePreviewKind, ext: &str) -> &'static str {
    match kind {
        FilePreviewKind::Pdf => "application/pdf",
        FilePreviewKind::Image => match ext {
            ".svg" => "image/svg+xml",
            ".png" => "image/png",
            ".jpg" | ".jpeg" => "image/jpeg",
            ".webp" => "image/webp",
            ".gif" => "image/gif",
            ".avif" => "image/avif",
            ".bmp" => "image/bmp",
            ".ico" => "image/x-icon",
            _ => "application/octet-stream",
        },
        _ => "application/octet-stream",
    }
}

fn assert_authorized_file_path(abs_path: &Path, expected_canonical_path: &Path) -> Result<()> {
    let current = canonicalize_sync(abs_path);
    if current != expected_canonical_path {
        bail!("File path no longer matches the authorized file path.");
    }
    Ok(())
}

fn same_regular_identity(left: &Metadata, right: &Metadata) -> bool {
    if !left.is_file() || !right.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        left.dev() == right.dev() && left.ino() == right.ino()
    }
    #[cfg(not(unix))]
    {
        left.len() == right.len()
    }
}

/// Opens a regular non-symlink file after verifying its identity against `expected_canonical_path`.
pub fn open_authorized_file(
    abs_path: &Path,
    expected_canonical_path: &Path,
) -> Result<(File, Metadata)> {
    assert_authorized_file_path(abs_path, expected_canonical_path)?;

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }

    let file = opts
        .open(abs_path)
        .with_context(|| format!("Unable to open {}", abs_path.display()))?;
    assert_authorized_file_path(abs_path, expected_canonical_path)?;

    let fd_meta = file.metadata()?;
    if !fd_meta.is_file() {
        bail!("Path is not a file");
    }
    let path_meta = fs::symlink_metadata(abs_path)?;
    assert_authorized_file_path(abs_path, expected_canonical_path)?;

    if path_meta.file_type().is_symlink() || !same_regular_identity(&fd_meta, &path_meta) {
        bail!("File changed while it was being opened.");
    }
    Ok((file, fd_meta))
}

/// Reads up to `max_bytes` from `abs_path` while verifying the file did not race mid-read.
pub fn read_capped_file_preview(
    abs_path: &Path,
    max_bytes: usize,
    expected_canonical_path: Option<&Path>,
) -> Result<CappedFilePreview> {
    let fallback_canonical;
    let expected = match expected_canonical_path {
        Some(path) => path,
        None => {
            fallback_canonical = canonicalize_sync(abs_path);
            &fallback_canonical
        }
    };

    for attempt in 0..2 {
        let (before_meta, after_meta, bytes, truncated) = {
            let (file, before_meta) = open_authorized_file(abs_path, expected)?;
            let to_read = (before_meta.len() as usize).min(max_bytes);
            let mut buffer = Vec::with_capacity(to_read);
            let mut limited = file.take(to_read as u64);
            limited.read_to_end(&mut buffer)?;
            let file = limited.into_inner();
            let after_meta = file.metadata()?;
            let truncated = after_meta.len() > buffer.len() as u64;
            (before_meta, after_meta, buffer, truncated)
        };

        let path_meta = match fs::symlink_metadata(abs_path) {
            Ok(meta) => meta,
            Err(err) if attempt == 0 => {
                let _ = err;
                continue;
            }
            Err(err) => return Err(err.into()),
        };
        assert_authorized_file_path(abs_path, expected)?;
        if path_meta.file_type().is_symlink() || !path_meta.is_file() {
            if attempt == 0 {
                continue;
            }
            bail!("Preview path was replaced while it was being read.");
        }

        let before_ver = file_change_version_from_meta(&before_meta);
        let after_ver = file_change_version_from_meta(&after_meta);
        let path_ver = file_change_version_from_meta(&path_meta);
        if before_ver != after_ver || after_ver != path_ver {
            if attempt == 0 {
                continue;
            }
            bail!("File changed or was replaced while the preview was being read.");
        }

        return Ok(CappedFilePreview {
            path: abs_path.to_path_buf(),
            bytes,
            truncated,
            version: path_ver,
        });
    }

    bail!("Unable to read a stable file preview.")
}

fn decode_utf8_preview(bytes: &[u8], truncated: bool) -> Option<String> {
    if bytes.contains(&0) {
        return None;
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Some(text.to_string()),
        Err(err) => {
            // If we truncated at an exact byte cap inside a multi-byte UTF-8 sequence,
            // trim only that incomplete trailing character rather than falsely marking it binary.
            if truncated && err.error_len().is_none() && err.valid_up_to() > 0 {
                std::str::from_utf8(&bytes[..err.valid_up_to()])
                    .ok()
                    .map(str::to_string)
            } else {
                None
            }
        }
    }
}

/// Validates workspace path containment and builds a native [`FilePreviewState`].
/// The caller runs this on a blocking worker. PowerPoint previews use the server
/// presentation route instead, with this reader as a fallback if unavailable.
pub fn load_file_preview_state(
    workspace_roots: &[PathBuf],
    workspace_id: &str,
    requested_path: &Path,
    max_bytes: usize,
) -> Result<FilePreviewState> {
    let safe_path = assert_path_within_roots(workspace_roots, requested_path, "path")?;
    let title = safe_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("File preview")
        .to_string();
    let kind = classify_file_preview_kind(&safe_path);

    if matches!(kind, FilePreviewKind::Csv | FilePreviewKind::Xlsx) {
        let read = read_authorized_preview_bytes(workspace_roots, &safe_path, max_bytes)?;
        // The sheet reads the text of a large file again when someone wants to see it.
        let keeps_text = read.bytes.len() <= DEFAULT_PREVIEW_MAX_BYTES;
        let raw_text = if kind == FilePreviewKind::Csv && keeps_text {
            decode_utf8_preview(&read.bytes, read.truncated)
        } else {
            None
        };
        let path_str = read.safe_path.to_string_lossy().into_owned();
        return match crate::views::preview::read_spreadsheet(
            &read.safe_path,
            read.bytes,
            read.truncated,
        ) {
            Ok(mut spreadsheet) => {
                spreadsheet.file_version = Some(serde_json::to_value(&read.version)?);
                Ok(FilePreviewState {
                    workspace_id: workspace_id.to_string(),
                    path: path_str,
                    title,
                    content: raw_text,
                    is_binary: kind == FilePreviewKind::Xlsx,
                    is_markdown: false,
                    // Limits on what is shown are part of the sheet data.
                    truncated: read.truncated,
                    error: None,
                    spreadsheet: Some(spreadsheet),
                    image: None,
                    presentation: None,
                })
            }
            Err(err) => {
                let is_binary = kind == FilePreviewKind::Xlsx || raw_text.is_none();
                let message = if err.contains("default app") {
                    err
                } else {
                    format!("{err} Open it in your default app instead.")
                };
                Ok(FilePreviewState {
                    workspace_id: workspace_id.to_string(),
                    path: path_str,
                    title,
                    content: raw_text,
                    is_binary,
                    is_markdown: false,
                    truncated: read.truncated,
                    error: Some(message),
                    spreadsheet: None,
                    image: None,
                    presentation: None,
                })
            }
        };
    }

    if matches!(
        kind,
        FilePreviewKind::Pdf | FilePreviewKind::Docx | FilePreviewKind::WordText
    ) {
        let read = read_authorized_preview_bytes(workspace_roots, &safe_path, max_bytes)?;
        let mut preview = FilePreviewState {
            workspace_id: workspace_id.into(),
            path: safe_path.to_string_lossy().into_owned(),
            title,
            is_binary: true,
            truncated: read.truncated,
            ..Default::default()
        };
        if read.truncated {
            preview.error =
                Some("Document is too large to preview. Open it in the default app.".into());
        } else if kind == FilePreviewKind::Pdf {
            match PdfPreview::with_version(read.bytes, read.version) {
                Ok(page) => preview.image = Some(PreviewImage::Pdf(page)),
                Err(err) => preview.error = Some(format!("Cannot preview this PDF. {err}")),
            }
        } else {
            let opened = if kind == FilePreviewKind::Docx {
                WordPreview::open(&read.bytes)
                    .map(|pages| preview.image = Some(PreviewImage::Word(pages)))
            } else if let Some(Ok(pages)) = WordPreview::open_converted(&read.bytes) {
                preview.image = Some(PreviewImage::Word(pages));
                Ok(())
            } else {
                // Without its formatting, the text is still worth reading.
                cowork_office::docs::to_text(&read.bytes, &preview.title).map(|text| {
                    preview.content = Some(text);
                    preview.is_binary = false;
                })
            };
            if let Err(err) = opened {
                preview.error = Some(format!("Cannot preview this Word document. {err}"));
            }
        }
        return Ok(preview);
    }
    if needs_external_reader(kind) {
        let _ = open_authorized_file(&safe_path, &safe_path)?;
        let ext = get_extension_lower(&safe_path);
        let label = if ext.is_empty() {
            "rich document".to_string()
        } else {
            ext.to_ascii_uppercase()
        };
        return Ok(FilePreviewState {
            workspace_id: workspace_id.to_string(),
            path: safe_path.to_string_lossy().into_owned(),
            title,
            content: None,
            is_binary: true,
            is_markdown: false,
            truncated: false,
            error: Some(format!(
                "Rich preview for {label} documents is not available in the native app yet. Open it in your default app instead."
            )),
            spreadsheet: None,
            image: None,
            presentation: None,
        });
    }

    if kind == FilePreviewKind::Image {
        let read = read_capped_file_preview(&safe_path, max_bytes, Some(&safe_path))?;
        let mut preview = FilePreviewState {
            workspace_id: workspace_id.to_owned(),
            path: safe_path.to_string_lossy().into_owned(),
            title,
            is_binary: true,
            truncated: read.truncated,
            ..Default::default()
        };
        if read.truncated {
            preview.error =
                Some("Image is too large to preview. Open it in the default app.".into());
        } else {
            // The native reader runs off the UI thread. Decode only the bytes from
            // this authorized read and keep a bounded, shared image across frames.
            let image = crate::views::chat::attachments::shared_image_cache()
                .load_scaled(read.bytes, 1024.0, 2.0);
            if image.wait().is_ok() {
                preview.image = Some(PreviewImage::Raster(image));
            } else {
                preview.error =
                    Some("Could not decode this image. Open it in the default app.".into());
            }
        }
        return Ok(preview);
    }

    let capped = read_capped_file_preview(&safe_path, max_bytes, Some(&safe_path))?;
    if let Some(text) = decode_utf8_preview(&capped.bytes, capped.truncated) {
        Ok(FilePreviewState {
            workspace_id: workspace_id.to_string(),
            path: safe_path.to_string_lossy().into_owned(),
            title,
            content: Some(text),
            is_binary: false,
            is_markdown: kind == FilePreviewKind::Markdown,
            truncated: capped.truncated,
            error: None,
            spreadsheet: None,
            image: None,
            presentation: None,
        })
    } else {
        // As text, a .pot file is a list of translations. Otherwise it is an old PowerPoint
        // template, and the workspace draws its slides.
        let is_template = get_extension_lower(&safe_path) == ".pot"
            && cowork_office::slides::is_old(&capped.bytes);
        Ok(FilePreviewState {
            workspace_id: workspace_id.to_string(),
            path: safe_path.to_string_lossy().into_owned(),
            title,
            content: None,
            is_binary: true,
            is_markdown: false,
            truncated: capped.truncated,
            error: None,
            spreadsheet: None,
            image: None,
            presentation: is_template.then(|| Box::new(PresentationPreviewData::loading())),
        })
    }
}

/// Result of a workspace-bounded raw byte preview read.
#[derive(Clone, Debug, PartialEq)]
pub struct AuthorizedPreviewRead {
    pub safe_path: PathBuf,
    pub kind: FilePreviewKind,
    pub bytes: Vec<u8>,
    pub truncated: bool,
    pub file_size: u64,
    pub version: FileChangeVersion,
}

/// Reads up to `max_bytes` from an authorized regular file inside `workspace_roots`.
pub fn read_authorized_preview_bytes(
    workspace_roots: &[PathBuf],
    requested_path: &Path,
    max_bytes: usize,
) -> Result<AuthorizedPreviewRead> {
    let safe_path = assert_path_within_roots(workspace_roots, requested_path, "path")?;
    let kind = classify_file_preview_kind(&safe_path);
    let capped = read_capped_file_preview(&safe_path, max_bytes, Some(&safe_path))?;
    Ok(AuthorizedPreviewRead {
        safe_path,
        kind,
        bytes: capped.bytes,
        truncated: capped.truncated,
        file_size: capped.version.size,
        version: capped.version,
    })
}

/// Reads a picture the user picked in the system's file dialog.
pub(crate) fn read_picked_picture(path: &Path) -> Result<Vec<u8>> {
    const MAX_BYTES: usize = 32 * 1024 * 1024;
    let read = read_capped_file_preview(path, MAX_BYTES, None)?;
    if read.truncated {
        bail!("It is larger than 32 MB.");
    }
    Ok(read.bytes)
}

/// Atomically replaces an authorized workspace PDF using Darkline's durable temp-file writer,
/// serialized with the shared cross-process `cowork-config` file lock and refusing to overwrite
/// external edits when `force` is `false`.
pub fn write_authorized_pdf_bytes(
    workspace_roots: &[PathBuf],
    requested_path: &Path,
    expected_version: Option<&FileChangeVersion>,
    bytes: &[u8],
    force: bool,
) -> Result<FileChangeVersion> {
    write_authorized_pdf_bytes_inner(
        workspace_roots,
        requested_path,
        expected_version,
        bytes,
        force,
        FileLockOptions::default(),
        || {},
    )
}

fn write_authorized_pdf_bytes_inner(
    workspace_roots: &[PathBuf],
    requested_path: &Path,
    expected_version: Option<&FileChangeVersion>,
    bytes: &[u8],
    force: bool,
    lock_options: FileLockOptions,
    before_replace: impl FnOnce(),
) -> Result<FileChangeVersion> {
    use std::io::Write as _;

    let safe_path = assert_path_within_roots(workspace_roots, requested_path, "path")?;
    with_file_lock_sync(
        &safe_path,
        || -> Result<FileChangeVersion> {
            let locked_path = assert_path_within_roots(workspace_roots, requested_path, "path")?;
            if locked_path != safe_path {
                bail!(
                    "conflict: Target PDF path changed while acquiring lock for {}.",
                    requested_path.display()
                );
            }
            let (_, meta) = open_authorized_file(&safe_path, &safe_path)?;
            let initial_version = file_change_version_from_meta(&meta);
            if !force
                && let Some(expected) = expected_version
                && &initial_version != expected
            {
                bail!(
                    "conflict: This PDF changed on disk since it was opened. Reload to see external edits, or save again to overwrite."
                );
            }

            let (tmp_path, mut tmp_file) =
                reader_ops::pdf::durable::create_beside(&safe_path, "pdf").with_context(|| {
                    format!("Unable to stage PDF save beside {}", safe_path.display())
                })?;
            let publish_res = (|| -> Result<()> {
                tmp_file
                    .write_all(bytes)
                    .and_then(|()| tmp_file.sync_all())
                    .with_context(|| {
                        format!("Unable to write staged PDF {}", tmp_path.display())
                    })?;
                drop(tmp_file);
                before_replace();
                let rechecked_path =
                    assert_path_within_roots(workspace_roots, requested_path, "path")?;
                if rechecked_path != safe_path {
                    bail!(
                        "conflict: Target PDF path changed before replace for {}.",
                        requested_path.display()
                    );
                }
                assert_authorized_file_path(&safe_path, &safe_path)?;
                if !force {
                    let (_, current_meta) = open_authorized_file(&safe_path, &safe_path)?;
                    if file_change_version_from_meta(&current_meta) != initial_version {
                        bail!(
                            "conflict: This PDF changed on disk while saving. Reload to see external edits, or save again to overwrite."
                        );
                    }
                }
                reader_ops::pdf::durable::replace(&tmp_path, &safe_path)
                    .with_context(|| format!("Unable to replace {}", safe_path.display()))?;
                Ok(())
            })();
            if let Err(err) = publish_res {
                let _ = fs::remove_file(&tmp_path);
                return Err(err);
            }
            let meta = fs::symlink_metadata(&safe_path)?;
            Ok(file_change_version_from_meta(&meta))
        },
        lock_options,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn capped_preview_handles_multibyte_truncation_and_markdown() {
        let tmp = tempdir().unwrap();
        let md = tmp.path().join("README.md");
        fs::write(&md, "# Hello\n\n😀😀😀").unwrap();

        // Cut right inside a 4-byte emoji.
        let root = vec![tmp.path().to_path_buf()];
        let preview = load_file_preview_state(&root, "ws-1", &md, 11).unwrap();
        assert!(!preview.is_binary);
        assert!(preview.is_markdown);
        assert!(preview.truncated);
        assert_eq!(preview.content.as_deref(), Some("# Hello\n\n"));
        assert!(preview.error.is_none());
    }

    #[test]
    fn image_preview_keeps_the_authorized_pixels_and_rejects_incomplete_images() {
        let tmp = tempdir().unwrap();
        let roots = &[tmp.path().to_owned()];
        let file = tmp.path().join("chart.svg");
        fs::write(
            &file,
            include_bytes!("../../examples/release-check/Cool.svg"),
        )
        .unwrap();
        let read = |limit| load_file_preview_state(roots, "ws", &file, limit).unwrap();
        let preview = read(DEFAULT_PREVIEW_MAX_BYTES);
        let capped = read(64);
        assert!(capped.truncated && capped.image.is_none() && capped.error.is_some());
        fs::write(&file, b"not an image").unwrap();
        let corrupt = read(DEFAULT_PREVIEW_MAX_BYTES);
        assert!(corrupt.image.is_none() && corrupt.error.is_some());
        let Some(PreviewImage::Raster(image)) = preview.image else {
            panic!("missing authorized image");
        };
        assert_eq!(image.intrinsic_size(), Some([480.0, 256.0]));
    }

    #[test]
    fn rich_documents_return_open_in_default_app_fallback() {
        let tmp = tempdir().unwrap();
        let slides = tmp.path().join("deck.pptx");
        fs::write(&slides, b"PK\x03\x04dummy-pptx").unwrap();
        let root = vec![tmp.path().to_path_buf()];

        let preview = load_file_preview_state(&root, "ws-1", &slides, 1024).unwrap();
        assert!(preview.is_binary);
        assert!(preview.content.is_none());
        assert!(preview.spreadsheet.is_none());
        assert!(
            preview
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("default app")
        );

        let corrupt_sheet = tmp.path().join("broken.xlsx");
        fs::write(&corrupt_sheet, b"not-a-valid-zip").unwrap();
        let sheet_fallback = load_file_preview_state(&root, "ws-1", &corrupt_sheet, 1024).unwrap();
        assert!(sheet_fallback.is_binary);
        assert!(sheet_fallback.spreadsheet.is_none());
        assert!(
            sheet_fallback
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("default app")
        );
    }

    #[test]
    fn a_pot_file_is_a_template_or_a_list_of_translations() {
        let tmp = tempdir().unwrap();
        let roots = [tmp.path().to_path_buf()];
        let path = tmp.path().join("plan.POT");
        let read = || load_file_preview_state(&roots, "ws-1", &path, 1024).unwrap();
        fs::write(&path, "msgid \"Save\"\nmsgstr \"\"\n").unwrap();
        let text = read();
        assert!(text.content.is_some() && text.presentation.is_none());

        let deck = include_bytes!("../../../cowork-office/tests/fixtures/deck.ppt");
        fs::write(&path, deck).unwrap();
        let template = read();
        assert!(template.presentation.as_ref().is_some_and(|p| p.loading));
        // The workspace is asked for the slides.
        let mut state = crate::state::AppState::default();
        let root = tmp.path().to_string_lossy();
        let workspace = crate::state::WorkspaceRecord::new("ws-1", "Demo", root, 1);
        state.workspaces.push(workspace);
        let open = crate::actions::ShellAction::OpenFilePreview(Box::new(template));
        state.dispatch(crate::actions::Action::Shell(open));
        assert_eq!(state.pending_presentation_rpcs.len(), 1);
    }

    #[test]
    fn loads_csv_spreadsheet_preview_and_preserves_raw_content() {
        let tmp = tempdir().unwrap();
        let csv_path = tmp.path().join("budget.csv");
        let csv_body = "Item,Amount\nCompute,120.50\nStorage,45\n";
        fs::write(&csv_path, csv_body).unwrap();
        let root = vec![tmp.path().to_path_buf()];

        let preview = load_file_preview_state(&root, "ws-1", &csv_path, 4096).unwrap();
        assert!(!preview.is_binary);
        assert!(preview.error.is_none());
        assert_eq!(preview.content.as_deref(), Some(csv_body));
        let sp = preview.spreadsheet.expect("spreadsheet grid should decode");
        let expected = file_change_version_from_meta(&fs::metadata(&csv_path).unwrap());
        assert_eq!(
            sp.file_version,
            Some(serde_json::to_value(expected).unwrap())
        );
        let cost = sp.book.sheets[0].cell(1, 1).expect("a value in B2");
        assert_eq!(sp.book.shown(cost).text, "120.50");
    }

    #[test]
    fn long_documents_open_past_the_limit_for_other_files() {
        let tmp = tempdir().unwrap();
        let root = vec![tmp.path().to_path_buf()];
        let filler = "x".repeat(DEFAULT_PREVIEW_MAX_BYTES);
        for (name, text) in [
            ("a.rtf", format!(r"{{\rtf1 Hello{{\*\unknown {filler}}}}}")),
            ("a.txt", filler.clone() + "x"),
        ] {
            let path = tmp.path().join(name);
            fs::write(&path, text).unwrap();
            let limit = preview_max_bytes(&path);
            let preview = load_file_preview_state(&root, "ws-1", &path, limit).unwrap();
            let is_pages = matches!(preview.image, Some(PreviewImage::Word(_)));
            assert_eq!(
                (is_pages, preview.truncated),
                (name == "a.rtf", name == "a.txt")
            );
            assert_eq!(preview.error, None);
        }
    }

    #[test]
    fn older_workbooks_open_as_sheets() {
        let tmp = tempdir().unwrap();
        let root = vec![tmp.path().to_path_buf()];
        let book = include_bytes!("../../tests/fixtures/spreadsheets/workbook.xls");
        let path = tmp.path().join("Budget.XLS");
        fs::write(&path, book).unwrap();

        let preview =
            load_file_preview_state(&root, "ws-1", &path, DEFAULT_PREVIEW_MAX_BYTES).unwrap();
        assert!(preview.is_binary && preview.error.is_none());
        assert!(!preview.truncated);
        let sheets = &preview.spreadsheet.as_ref().unwrap().book.sheets;
        assert!(sheets.iter().all(|s| !s.truncated) && sheets[2].rows.len() > 500);

        for name in ["a.xlsb", "a.ods", "a.xla", "a.xlam", "a.xlsm"] {
            assert_eq!(
                classify_file_preview_kind(Path::new(name)),
                FilePreviewKind::Xlsx,
                "{name}"
            );
        }
    }

    #[test]
    fn rejects_files_outside_workspace_roots_and_detects_binary_nul() {
        let ws = tempdir().unwrap();
        let outside = tempdir().unwrap();
        let secret = outside.path().join("secret.txt");
        fs::write(&secret, "top-secret").unwrap();

        let err = load_file_preview_state(&[ws.path().to_path_buf()], "ws-1", &secret, 1024)
            .unwrap_err()
            .to_string();
        assert!(err.contains("outside allowed workspace roots"));

        let bin = ws.path().join("blob.dat");
        fs::write(&bin, b"abc\0def").unwrap();
        let preview =
            load_file_preview_state(&[ws.path().to_path_buf()], "ws-1", &bin, 1024).unwrap();
        assert!(preview.is_binary);
        assert!(preview.content.is_none());

        // Strict single-workspace isolation: files inside an unauthorized sibling workspace fail closed.
        let sibling_preview =
            load_file_preview_state(&[outside.path().to_path_buf()], "ws-2", &bin, 1024)
                .unwrap_err()
                .to_string();
        assert!(sibling_preview.contains("outside allowed workspace roots"));
    }

    #[test]
    fn reads_authorized_preview_bytes_with_spreadsheet_kind_and_boundary_check() {
        let ws = tempdir().unwrap();
        let outside = tempdir().unwrap();
        let sheet = ws.path().join("budget.xlsx");
        fs::write(&sheet, b"PK\x03\x04spreadsheet-bytes").unwrap();

        let root = vec![ws.path().to_path_buf()];
        let full = read_authorized_preview_bytes(&root, &sheet, 1024).unwrap();
        assert_eq!(full.kind, FilePreviewKind::Xlsx);
        assert_eq!(full.bytes, b"PK\x03\x04spreadsheet-bytes");
        assert!(!full.truncated);
        assert_eq!(full.file_size, b"PK\x03\x04spreadsheet-bytes".len() as u64);

        let capped = read_authorized_preview_bytes(&root, &sheet, 4).unwrap();
        assert_eq!(capped.bytes, b"PK\x03\x04");
        assert!(capped.truncated);
        assert_eq!(capped.file_size, full.file_size);

        let escape = outside.path().join("secret.xlsx");
        fs::write(&escape, b"nope").unwrap();
        let err = read_authorized_preview_bytes(&root, &escape, 1024)
            .unwrap_err()
            .to_string();
        assert!(err.contains("outside allowed workspace roots"));
    }

    #[test]
    fn pdf_save_takes_shared_file_lock_and_rejects_pre_replace_conflict() {
        let ws = tempdir().unwrap();
        let lock_dir = tempdir().unwrap();
        let pdf = ws.path().join("doc.pdf");
        fs::write(&pdf, b"v1").unwrap();
        let roots = vec![fs::canonicalize(ws.path()).unwrap()];
        let initial = file_change_version_from_meta(&fs::symlink_metadata(&pdf).unwrap());

        // Concurrent external edit arriving right before `replace` is rejected and cleaned up.
        let pdf_for_hook = pdf.clone();
        let err = write_authorized_pdf_bytes_inner(
            &roots,
            &pdf,
            Some(&initial),
            b"v2-desktop",
            false,
            FileLockOptions {
                lock_root: Some(lock_dir.path().to_path_buf()),
                ..Default::default()
            },
            move || {
                fs::write(&pdf_for_hook, b"v2-agent-longer").unwrap();
            },
        )
        .unwrap_err()
        .to_string();
        assert!(err.starts_with("conflict:"), "{err}");
        assert_eq!(fs::read(&pdf).unwrap(), b"v2-agent-longer");
        let entries: Vec<_> = fs::read_dir(ws.path()).unwrap().collect();
        assert_eq!(entries.len(), 1, "staged temp file must be removed");

        // Holding the shared `cowork_config` lock blocks a concurrent PDF save.
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let pdf_canon = fs::canonicalize(&pdf).unwrap();
        let lock_root_bg = lock_dir.path().to_path_buf();
        let holder = std::thread::spawn(move || {
            with_file_lock_sync::<_, cowork_config::ConfigError, _>(
                &pdf_canon,
                || {
                    locked_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Ok(())
                },
                FileLockOptions {
                    lock_root: Some(lock_root_bg),
                    ..Default::default()
                },
            )
            .unwrap();
        });
        locked_rx.recv().unwrap();
        let timeout_err = write_authorized_pdf_bytes_inner(
            &roots,
            &pdf,
            None,
            b"v3",
            true,
            FileLockOptions {
                lock_root: Some(lock_dir.path().to_path_buf()),
                acquire_timeout_ms: Some(40),
                retry_delay_ms: Some(5),
            },
            || {},
        )
        .unwrap_err();
        release_tx.send(()).unwrap();
        holder.join().unwrap();
        assert!(
            timeout_err
                .downcast_ref::<cowork_config::ConfigError>()
                .is_some_and(|e| matches!(e, cowork_config::ConfigError::FileLockTimeout { .. })),
            "expected FileLockTimeout, got {timeout_err:?}"
        );
    }
}
