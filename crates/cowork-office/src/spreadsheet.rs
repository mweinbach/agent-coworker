//! Native Rust Spreadsheet (`CSV` & `XLSX`) snapshot reader, version inspector, and lossless batch patcher
//! (`src/server/spreadsheet/{read,write,util}.ts` parity).

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
#[cfg(not(unix))]
use std::time::UNIX_EPOCH;

use cowork_config::{
    ConfigError, FileLockOptions, file_lock_root_for_cowork_home, with_file_lock_sync,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::sheets;
use super::spreadsheet_staging;
use super::xlsx::{
    CellCoords, MAX_COLUMN_WIDTH_PX, MAX_OOXML_COLUMN_WIDTH, MAX_SPREADSHEET_COLS, MAX_XLSX_CELLS,
    SpreadsheetCellStyle, SpreadsheetChartSummary, SpreadsheetTableSummary, decode_column_width,
    encode_cell_address, encode_cell_range, encode_col_name, encode_column_width,
    parse_strict_a1_address, parse_xlsx_workbook,
};
use super::zip_guard::MAX_OOXML_COMPRESSED_BYTES;

pub const OUTSIDE_WORKSPACE_MESSAGE: &str = "Path is outside the workspace root.";
pub const FILE_CHANGED_MESSAGE: &str = "Spreadsheet file changed on disk; reload before saving.";
pub const FILE_READ_ONLY_MESSAGE: &str = "This file is read-only, so it was not changed.";
pub const MAX_WORKBOOK_SNAPSHOT_CELLS: usize = 50_000;
pub const MAX_SNAPSHOT_ROWS_PER_SHEET: usize = 2_000;
pub const MAX_SNAPSHOT_COLS_PER_SHEET: usize = 200;
pub const MAX_BATCH_PATCH_OPERATIONS: usize = 50_000;
pub const MAX_CSV_EXPANSION_ENTRIES: usize = 50_000;
pub const MAX_CSV_BYTES: usize = 100 * 1024 * 1024;

pub use cowork_protocol::file_change::{FileChangeVersion, file_change_version_from_metadata};

const OLD_FILE_MESSAGE: &str =
    "This file has an older format and stays as it is. Save the changes as a new .xlsx file.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpreadsheetFileKind {
    Csv,
    Xlsx,
}

impl SpreadsheetFileKind {
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "csv" | "tsv" => Some(Self::Csv),
            "xlsx" | "xlsm" | "xltx" | "xltm" | "xlam" => Some(Self::Xlsx),
            _ => None,
        }
    }

    /// The same for reading, where an older workbook is like the .xlsx that it becomes.
    fn to_read(path: &Path) -> Option<Self> {
        let is_old = sheets::older::has_old_name(&path.to_string_lossy());
        Self::from_path(path).or(is_old.then_some(Self::Xlsx))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpreadsheetPreviewCell {
    pub row: usize,
    pub col: usize,
    pub address: String,
    pub value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub formatted_value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_value: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub formula: Option<String>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub cell_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<SpreadsheetCellStyle>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpreadsheetMergedRange {
    #[serde(rename = "ref")]
    pub range_ref: String,
    pub start_row: usize,
    pub start_col: usize,
    pub end_row: usize,
    pub end_col: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpreadsheetColumnWidth {
    pub col: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width_chars: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width_px: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpreadsheetWorkbookSnapshotSheet {
    pub id: String,
    pub name: String,
    pub row_count: usize,
    pub col_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loaded_row_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loaded_col_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated_rows: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated_cols: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
    pub cells: Vec<SpreadsheetPreviewCell>,
    pub merged_cells: Vec<SpreadsheetMergedRange>,
    pub column_widths: Vec<SpreadsheetColumnWidth>,
    pub tables: Vec<SpreadsheetTableSummary>,
    pub charts: Vec<SpreadsheetChartSummary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpreadsheetWorkbookSnapshot {
    pub kind: SpreadsheetFileKind,
    pub path: String,
    pub filename: String,
    pub file_version: FileChangeVersion,
    pub sheets: Vec<SpreadsheetWorkbookSnapshotSheet>,
    pub active_sheet_name: String,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpreadsheetErrorPayload {
    pub kind: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SpreadsheetWorkbookSnapshotResult {
    Ok {
        ok: bool,
        workbook: SpreadsheetWorkbookSnapshot,
    },
    Err {
        ok: bool,
        error: SpreadsheetErrorPayload,
        warnings: Vec<String>,
    },
}

impl SpreadsheetWorkbookSnapshotResult {
    pub fn ok(workbook: SpreadsheetWorkbookSnapshot) -> Self {
        Self::Ok { ok: true, workbook }
    }

    pub fn err(kind: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Err {
            ok: false,
            error: SpreadsheetErrorPayload {
                kind: kind.into(),
                message: message.into(),
            },
            warnings: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SpreadsheetFileVersionResult {
    Ok {
        ok: bool,
        version: FileChangeVersion,
    },
    Err {
        ok: bool,
        error: SpreadsheetErrorPayload,
        warnings: Vec<String>,
    },
}

impl SpreadsheetFileVersionResult {
    pub fn ok(version: FileChangeVersion) -> Self {
        Self::Ok { ok: true, version }
    }

    pub fn err(kind: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Err {
            ok: false,
            error: SpreadsheetErrorPayload {
                kind: kind.into(),
                message: message.into(),
            },
            warnings: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SpreadsheetEditResult {
    Ok {
        ok: bool,
        /// The version of the file after the change, unless nothing was written.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<FileChangeVersion>,
    },
    Err {
        ok: bool,
        error: SpreadsheetErrorPayload,
    },
}

impl SpreadsheetEditResult {
    pub fn ok() -> Self {
        Self::Ok {
            ok: true,
            version: None,
        }
    }

    pub fn saved(version: FileChangeVersion) -> Self {
        Self::Ok {
            ok: true,
            version: Some(version),
        }
    }

    pub fn err(kind: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Err {
            ok: false,
            error: SpreadsheetErrorPayload {
                kind: kind.into(),
                message: message.into(),
            },
        }
    }

    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok { ok: true, .. })
    }
}

fn deserialize_optional_nullable<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpreadsheetCellStylePatch {
    #[serde(
        default,
        deserialize_with = "deserialize_optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub bold: Option<Option<bool>>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub italic: Option<Option<bool>>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub font_size: Option<Option<f64>>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub horizontal_align: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub fill_color: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub text_color: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub number_format: Option<Option<String>>,
}

impl SpreadsheetCellStylePatch {
    pub fn has_any_change(&self) -> bool {
        self.bold.is_some()
            || self.italic.is_some()
            || self.font_size.is_some()
            || self.horizontal_align.is_some()
            || self.fill_color.is_some()
            || self.text_color.is_some()
            || self.number_format.is_some()
    }

    pub fn validate(&self) -> Result<(), String> {
        if !self.has_any_change() {
            return Err("style must include at least one change".to_owned());
        }
        if let Some(Some(sz)) = self.font_size
            && (!sz.is_finite() || sz <= 0.0)
        {
            return Err("fontSize must be a positive number".to_owned());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum SpreadsheetBatchPatchOperation {
    #[serde(rename_all = "camelCase")]
    Cell {
        #[serde(skip_serializing_if = "Option::is_none")]
        sheet_name: Option<String>,
        address: String,
        raw_input: String,
    },
    #[serde(rename_all = "camelCase")]
    Format {
        #[serde(skip_serializing_if = "Option::is_none")]
        sheet_name: Option<String>,
        range: String,
        style: SpreadsheetCellStylePatch,
    },
    #[serde(rename_all = "camelCase")]
    Merge {
        #[serde(skip_serializing_if = "Option::is_none")]
        sheet_name: Option<String>,
        range: String,
        merged: bool,
    },
    #[serde(rename_all = "camelCase")]
    ColumnWidth {
        #[serde(skip_serializing_if = "Option::is_none")]
        sheet_name: Option<String>,
        col: usize,
        width_px: Option<f64>,
    },
    /// Any operation of the sheet engine, written as in the `sheet_edit` tool.
    Edit { operation: Value },
    /// Puts earlier contents of the whole file back, in Base64, to undo a saved change.
    Restore { content: String },
    /// Puts a whole changed file in place that is too large to send. The app wrote it with
    /// [`crate::spreadsheet_staging::stage`].
    Replace { path: PathBuf, size: u64 },
}

#[derive(Debug, Clone)]
pub struct SpreadsheetWorkbookRequest {
    pub cwd: PathBuf,
    pub file_path: String,
    pub sheet_name: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SpreadsheetBatchPatchRequest {
    pub cwd: PathBuf,
    pub cowork_home: PathBuf,
    pub file_path: String,
    pub operations: Vec<SpreadsheetBatchPatchOperation>,
    pub expected_file_version: Option<FileChangeVersion>,
    /// The name of a new file beside this one that gets the result. This one stays as it is then.
    pub save_as: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStatIdentity {
    dev: u64,
    ino: u64,
    size: u64,
    mtime_ns: i128,
    ctime_ns: i128,
}

/// Whether this process may change a file. A save replaces the file, which would work even for one
/// that is marked read-only.
pub fn can_write(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: `path` is a string that ends in NUL and lives until the call returns.
        let denied = unsafe { libc::access(path.as_ptr(), libc::W_OK) } != 0;
        // Other problems, such as a missing file, are for the reader and the writer to report.
        !denied
            || !matches!(
                std::io::Error::last_os_error().raw_os_error(),
                Some(libc::EACCES | libc::EPERM | libc::EROFS)
            )
    }
    #[cfg(not(unix))]
    {
        fs::metadata(path).map_or(true, |meta| !meta.permissions().readonly())
    }
}

fn stat_identity(meta: &fs::Metadata) -> FileStatIdentity {
    #[cfg(unix)]
    {
        FileStatIdentity {
            dev: meta.dev(),
            ino: meta.ino(),
            size: meta.len(),
            mtime_ns: (meta.mtime() as i128) * 1_000_000_000 + (meta.mtime_nsec() as i128),
            ctime_ns: (meta.ctime() as i128) * 1_000_000_000 + (meta.ctime_nsec() as i128),
        }
    }
    #[cfg(not(unix))]
    {
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos() as i128);
        FileStatIdentity {
            dev: 0,
            ino: 0,
            size: meta.len(),
            mtime_ns,
            ctime_ns: mtime_ns,
        }
    }
}

fn open_regular_file_nofollow(path: &Path) -> Result<(fs::File, fs::Metadata), std::io::Error> {
    #[cfg(not(unix))]
    {
        let lmeta = fs::symlink_metadata(path)?;
        if lmeta.file_type().is_symlink() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Path is a symbolic link.",
            ));
        }
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Path is not a file.",
        ));
    }
    Ok((file, meta))
}

fn read_bounded_regular_file(
    path: &Path,
    max_bytes: usize,
) -> Result<(Vec<u8>, fs::Metadata), std::io::Error> {
    let (file, meta) = open_regular_file_nofollow(path)?;
    let limit = max_bytes as u64;
    if meta.len() > limit {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("Spreadsheet file exceeds the {max_bytes}-byte size limit."),
        ));
    }
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(4 * 1024 * 1024));
    file.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("Spreadsheet file exceeds the {max_bytes}-byte size limit."),
        ));
    }
    Ok((bytes, meta))
}

pub fn read_file_change_version(path: &Path) -> Result<FileChangeVersion, std::io::Error> {
    let meta = fs::metadata(path)?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Path is not a file",
        ));
    }
    Ok(file_change_version_from_metadata(&meta))
}

#[derive(Debug, Clone)]
pub enum WorkspacePathError {
    NotFound,
    OutsideWorkspace,
    Io(String),
}

pub fn resolve_workspace_file_path(
    cwd: &Path,
    file_path: &str,
) -> Result<PathBuf, WorkspacePathError> {
    let workspace_root = fs::canonicalize(cwd).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            WorkspacePathError::NotFound
        } else {
            WorkspacePathError::Io(e.to_string())
        }
    })?;
    let p = Path::new(file_path);
    let candidate = if p.is_absolute() {
        p.to_path_buf()
    } else {
        workspace_root.join(p)
    };
    // Gate lexically before touching the filesystem: canonicalizing an out-of-workspace path
    // (a Windows UNC share) can make the host contact a remote server.
    if !cowork_config::lexical_gate::passes_pre_canonical_gate(&candidate, cwd) {
        return Err(WorkspacePathError::OutsideWorkspace);
    }
    let resolved = match fs::canonicalize(&candidate) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let lexical = cowork_config::normalize_lexical_path(&candidate);
            let mut ancestor = lexical.as_path();
            while let Some(parent) = ancestor.parent() {
                if let Ok(canon_parent) = fs::canonicalize(parent) {
                    if !canon_parent.starts_with(&workspace_root) {
                        return Err(WorkspacePathError::OutsideWorkspace);
                    }
                    break;
                }
                ancestor = parent;
            }
            return Err(WorkspacePathError::NotFound);
        }
        Err(e) => return Err(WorkspacePathError::Io(e.to_string())),
    };
    if !resolved.starts_with(&workspace_root) {
        return Err(WorkspacePathError::OutsideWorkspace);
    }
    Ok(resolved)
}

fn path_failure_payload(err: WorkspacePathError) -> (&'static str, String) {
    match err {
        WorkspacePathError::OutsideWorkspace => {
            ("outside_workspace", OUTSIDE_WORKSPACE_MESSAGE.to_owned())
        }
        WorkspacePathError::NotFound | WorkspacePathError::Io(_) => {
            ("not_found", "Spreadsheet file was not found.".to_owned())
        }
    }
}

pub fn validate_xlsx_zip_signature(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() >= 4 && bytes[0] == 0x50 && bytes[1] == 0x4b {
        return Ok(());
    }
    Err("XLSX file is not a valid Office Open XML zip package.".to_owned())
}

pub fn read_spreadsheet_file_version(cwd: &Path, file_path: &str) -> SpreadsheetFileVersionResult {
    let resolved = match resolve_workspace_file_path(cwd, file_path) {
        Ok(p) => p,
        Err(err) => {
            let (kind, msg) = path_failure_payload(err);
            return SpreadsheetFileVersionResult::err(kind, msg);
        }
    };
    if SpreadsheetFileKind::to_read(&resolved).is_none() {
        return SpreadsheetFileVersionResult::err(
            "unsupported_format",
            "Spreadsheet file versions support CSV and Excel files.",
        );
    }
    match fs::metadata(&resolved) {
        Ok(meta) => SpreadsheetFileVersionResult::ok(file_change_version_from_metadata(&meta)),
        Err(e) => {
            let kind = if e.kind() == std::io::ErrorKind::NotFound {
                "not_found"
            } else {
                "parse_error"
            };
            SpreadsheetFileVersionResult::err(kind, e.to_string())
        }
    }
}

pub fn read_spreadsheet_workbook_snapshot(
    req: &SpreadsheetWorkbookRequest,
) -> SpreadsheetWorkbookSnapshotResult {
    let resolved = match resolve_workspace_file_path(&req.cwd, &req.file_path) {
        Ok(p) => p,
        Err(err) => {
            let (kind, msg) = path_failure_payload(err);
            return SpreadsheetWorkbookSnapshotResult::err(kind, msg);
        }
    };
    let Some(kind) = SpreadsheetFileKind::to_read(&resolved) else {
        return SpreadsheetWorkbookSnapshotResult::err(
            "unsupported_format",
            "Spreadsheet workbook snapshots support CSV and Excel files.",
        );
    };
    let max_bytes = match kind {
        SpreadsheetFileKind::Csv => MAX_CSV_BYTES,
        SpreadsheetFileKind::Xlsx => MAX_OOXML_COMPRESSED_BYTES,
    };
    let (bytes, meta) = match read_bounded_regular_file(&resolved, max_bytes) {
        Ok(pair) => pair,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return SpreadsheetWorkbookSnapshotResult::err(
                "not_found",
                "Spreadsheet file was not found.",
            );
        }
        Err(e) => return SpreadsheetWorkbookSnapshotResult::err("parse_error", e.to_string()),
    };
    let file_version = file_change_version_from_metadata(&meta);
    let filename = resolved
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("workbook")
        .to_owned();
    let path_str = resolved.to_string_lossy().into_owned();

    match kind {
        SpreadsheetFileKind::Csv => {
            let text = match std::str::from_utf8(&bytes) {
                Ok(s) => s,
                Err(e) => {
                    return SpreadsheetWorkbookSnapshotResult::err(
                        "parse_error",
                        format!("Invalid UTF-8 CSV content: {e}"),
                    );
                }
            };
            if let Err(msg) = validate_csv_quote_balance(text) {
                return SpreadsheetWorkbookSnapshotResult::err("parse_error", msg);
            }
            let dialect = read_csv_dialect(text);
            let rows = parse_csv(dialect.content, dialect.delimiter);
            let row_count = rows.len();
            let col_count = rows.iter().map(Vec::len).max().unwrap_or(0);
            let vp = build_bounded_viewport(row_count, col_count, MAX_WORKBOOK_SNAPSHOT_CELLS);
            let mut warnings = Vec::new();
            if vp.truncated_rows || vp.truncated_cols {
                warnings.push(format!(
                    "CSV: workbook canvas snapshot is limited to {} rows x {} columns of {} rows x {} columns.",
                    vp.row_count, vp.col_count, row_count, col_count
                ));
            }
            let mut cells = Vec::new();
            for (r_idx, row) in rows.iter().take(vp.row_count).enumerate() {
                for (c_idx, val) in row.iter().take(vp.col_count).enumerate() {
                    if val.is_empty() {
                        continue;
                    }
                    cells.push(SpreadsheetPreviewCell {
                        row: r_idx,
                        col: c_idx,
                        address: encode_cell_address(CellCoords {
                            row: r_idx,
                            col: c_idx,
                        }),
                        value: val.clone(),
                        formatted_value: None,
                        raw_value: Some(Value::String(val.clone())),
                        formula: None,
                        cell_type: Some("s".to_owned()),
                        style: None,
                    });
                }
            }
            let sheet = SpreadsheetWorkbookSnapshotSheet {
                id: "sheet-1".to_owned(),
                name: "CSV".to_owned(),
                row_count,
                col_count,
                loaded_row_count: Some(vp.row_count),
                loaded_col_count: Some(vp.col_count),
                truncated_rows: Some(vp.truncated_rows),
                truncated_cols: Some(vp.truncated_cols),
                hidden: None,
                cells,
                merged_cells: Vec::new(),
                column_widths: Vec::new(),
                tables: Vec::new(),
                charts: Vec::new(),
            };
            SpreadsheetWorkbookSnapshotResult::ok(SpreadsheetWorkbookSnapshot {
                kind: SpreadsheetFileKind::Csv,
                path: path_str,
                filename,
                file_version,
                sheets: vec![sheet],
                active_sheet_name: "CSV".to_owned(),
                warnings,
            })
        }
        SpreadsheetFileKind::Xlsx => {
            let (bytes, left_out) = match sheets::older::modern(&bytes, &filename) {
                Ok(new) => new,
                Err(msg) => return SpreadsheetWorkbookSnapshotResult::err("parse_error", msg),
            };
            if let Err(msg) = validate_xlsx_zip_signature(&bytes) {
                return SpreadsheetWorkbookSnapshotResult::err("parse_error", msg);
            }
            let parsed = match parse_xlsx_workbook(&bytes, Some(MAX_XLSX_CELLS)) {
                Ok(p) => p,
                Err(msg) => {
                    if msg.contains("does not contain any worksheets") {
                        return SpreadsheetWorkbookSnapshotResult::err("empty_workbook", msg);
                    }
                    return SpreadsheetWorkbookSnapshotResult::err("parse_error", msg);
                }
            };
            let sheet_names: Vec<String> = parsed.sheets.iter().map(|s| s.name.clone()).collect();
            let active_sheet_name = req
                .sheet_name
                .as_ref()
                .filter(|name| sheet_names.contains(name))
                .cloned()
                .or_else(|| sheet_names.first().cloned())
                .unwrap_or_else(|| "Sheet1".to_owned());

            let sheet_dims: Vec<(String, usize, usize)> = parsed
                .sheets
                .iter()
                .map(|s| {
                    let (rc, cc) = compute_sheet_bounds(s);
                    (s.name.clone(), rc, cc)
                })
                .collect();

            let mut prioritized: Vec<&(String, usize, usize)> = sheet_dims
                .iter()
                .filter(|(n, _, _)| n == &active_sheet_name)
                .chain(
                    sheet_dims
                        .iter()
                        .filter(|(n, _, _)| n != &active_sheet_name),
                )
                .collect();

            let mut remaining = MAX_WORKBOOK_SNAPSHOT_CELLS;
            let mut viewports = BTreeMap::new();
            let mut warnings = left_out;
            for (name, rc, cc) in prioritized.drain(..) {
                let vp = build_bounded_viewport(*rc, *cc, remaining);
                remaining = remaining.saturating_sub(vp.row_count.saturating_mul(vp.col_count));
                if vp.truncated_rows || vp.truncated_cols {
                    warnings.push(format!(
                        "{name}: workbook canvas snapshot is limited to {} rows x {} columns of {} rows x {} columns.",
                        vp.row_count, vp.col_count, rc, cc
                    ));
                }
                viewports.insert(name.clone(), vp);
            }

            let mut out_sheets = Vec::with_capacity(parsed.sheets.len());
            for (idx, sheet) in parsed.sheets.into_iter().enumerate() {
                let (row_count, col_count) = compute_sheet_bounds(&sheet);
                let vp = viewports
                    .get(&sheet.name)
                    .copied()
                    .unwrap_or_else(|| build_bounded_viewport(row_count, col_count, 0));

                let mut cells = Vec::new();
                if vp.row_count > 0 && vp.col_count > 0 {
                    for (coords, cell) in &sheet.cells {
                        if coords.row > vp.end_row || coords.col > vp.end_col {
                            continue;
                        }
                        if cell.raw_value.is_none()
                            && cell.formula.is_none()
                            && cell.style.is_none()
                        {
                            continue;
                        }
                        cells.push(SpreadsheetPreviewCell {
                            row: coords.row,
                            col: coords.col,
                            address: cell.address.clone(),
                            value: cell.display_value.clone(),
                            formatted_value: None,
                            raw_value: cell.raw_value.clone(),
                            formula: cell.formula.clone(),
                            cell_type: cell.cell_type.clone(),
                            style: cell.style.clone(),
                        });
                    }
                }

                let mut merged_cells = Vec::new();
                if vp.row_count > 0 && vp.col_count > 0 {
                    for m in &sheet.merges {
                        if m.start.row > vp.end_row || m.start.col > vp.end_col {
                            continue;
                        }
                        merged_cells.push(SpreadsheetMergedRange {
                            range_ref: encode_cell_range(*m),
                            start_row: m.start.row,
                            start_col: m.start.col,
                            end_row: m.end.row,
                            end_col: m.end.col,
                        });
                    }
                }

                let mut column_widths = Vec::new();
                if vp.col_count > 0 {
                    for col in 0..=vp.end_col {
                        if let Some(&w) = sheet.raw_col_widths.get(&col)
                            && w.is_finite()
                            && (0.0..=MAX_OOXML_COLUMN_WIDTH).contains(&w)
                        {
                            let (width_px, width_chars) = decode_column_width(w);
                            column_widths.push(SpreadsheetColumnWidth {
                                col,
                                width_chars: Some(width_chars),
                                width_px: Some(width_px),
                            });
                        }
                    }
                }

                out_sheets.push(SpreadsheetWorkbookSnapshotSheet {
                    id: format!("sheet-{}", idx + 1),
                    name: sheet.name,
                    row_count,
                    col_count,
                    loaded_row_count: Some(vp.row_count),
                    loaded_col_count: Some(vp.col_count),
                    truncated_rows: Some(vp.truncated_rows),
                    truncated_cols: Some(vp.truncated_cols),
                    hidden: sheet.hidden.then_some(true),
                    cells,
                    merged_cells,
                    column_widths,
                    tables: sheet.tables,
                    charts: sheet.charts,
                });
            }

            SpreadsheetWorkbookSnapshotResult::ok(SpreadsheetWorkbookSnapshot {
                kind: SpreadsheetFileKind::Xlsx,
                path: path_str,
                filename,
                file_version,
                sheets: out_sheets,
                active_sheet_name,
                warnings,
            })
        }
    }
}

fn compute_sheet_bounds(sheet: &super::xlsx::ParsedXlsxSheet) -> (usize, usize) {
    let mut max_row: Option<usize> = None;
    let mut max_col: Option<usize> = None;
    if let Some(dim) = sheet.dimension {
        // Note: if dimension is "A1" on an empty sheet with no cells, check whether sheet is empty.
        if !sheet.cells.is_empty() || !sheet.merges.is_empty() || dim.end.row > 0 || dim.end.col > 0
        {
            max_row = Some(dim.end.row);
            max_col = Some(dim.end.col);
        }
    }
    for coords in sheet.cells.keys() {
        max_row = Some(max_row.map_or(coords.row, |r| r.max(coords.row)));
        max_col = Some(max_col.map_or(coords.col, |c| c.max(coords.col)));
    }
    for m in &sheet.merges {
        max_row = Some(max_row.map_or(m.end.row, |r| r.max(m.end.row)));
        max_col = Some(max_col.map_or(m.end.col, |c| c.max(m.end.col)));
    }
    match (max_row, max_col) {
        (Some(r), Some(c)) => (r + 1, c + 1),
        _ => (0, 0),
    }
}

#[derive(Debug, Clone, Copy)]
struct SheetViewport {
    row_count: usize,
    col_count: usize,
    end_row: usize,
    end_col: usize,
    truncated_rows: bool,
    truncated_cols: bool,
}

fn build_bounded_viewport(
    total_rows: usize,
    total_cols: usize,
    remaining_cells: usize,
) -> SheetViewport {
    let mut col_count = total_cols
        .min(MAX_SNAPSHOT_COLS_PER_SHEET)
        .min(remaining_cells);
    let mut row_count = 0usize;
    if total_rows > 0 && col_count > 0 {
        row_count = total_rows
            .min(MAX_SNAPSHOT_ROWS_PER_SHEET)
            .min(remaining_cells / col_count);
        if row_count == 0 {
            row_count = 1;
            col_count = col_count.min(remaining_cells);
        }
    }
    SheetViewport {
        row_count,
        col_count,
        end_row: row_count.saturating_sub(1),
        end_col: col_count.saturating_sub(1),
        truncated_rows: row_count < total_rows,
        truncated_cols: col_count < total_cols,
    }
}

// --- CSV Dialect & Parser ---

pub use cowork_protocol::spreadsheet_csv::{CsvDialect, read_csv_dialect};

fn validate_csv_quote_balance(input: &str) -> Result<(), String> {
    let mut in_quotes = false;
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '"' {
            continue;
        }
        if in_quotes && chars.peek() == Some(&'"') {
            chars.next();
            continue;
        }
        in_quotes = !in_quotes;
    }
    if in_quotes {
        return Err("CSV has an unterminated quoted field.".to_owned());
    }
    Ok(())
}

fn parse_csv(text: &str, delimiter: char) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    cowork_protocol::spreadsheet_csv::visit_rows(text, delimiter, usize::MAX, |row, _| {
        rows.push(row)
    });
    rows
}

// --- Batch Patching ---

#[derive(Debug)]
struct BatchOpFailure {
    index: Option<usize>,
    kind: &'static str,
    message: String,
}

impl From<ConfigError> for BatchOpFailure {
    fn from(e: ConfigError) -> Self {
        Self {
            index: None,
            kind: "write_error",
            message: e.to_string(),
        }
    }
}

pub fn patch_spreadsheet_batch(req: &SpreadsheetBatchPatchRequest) -> SpreadsheetEditResult {
    if req.operations.len() > MAX_BATCH_PATCH_OPERATIONS {
        return SpreadsheetEditResult::err(
            "parse_error",
            format!(
                "Spreadsheet patch batches are limited to {MAX_BATCH_PATCH_OPERATIONS} operations."
            ),
        );
    }
    for (idx, op) in req.operations.iter().enumerate() {
        if let SpreadsheetBatchPatchOperation::Format { style, .. } = op
            && let Err(msg) = style.validate()
        {
            return SpreadsheetEditResult::err(
                "parse_error",
                format!("Operation {} failed: {msg}", idx + 1),
            );
        }
    }
    if req.operations.is_empty() {
        return SpreadsheetEditResult::ok();
    }

    let resolved = match resolve_workspace_file_path(&req.cwd, &req.file_path) {
        Ok(p) => p,
        Err(err) => {
            let (kind, msg) = path_failure_payload(err);
            return SpreadsheetEditResult::err(kind, msg);
        }
    };

    let copy = match req.save_as.as_deref().map(|name| beside(&resolved, name)) {
        Some(None) => {
            return SpreadsheetEditResult::err("parse_error", "saveAs is not the name of a file.");
        }
        copy => copy.flatten(),
    };

    let lock_opts = FileLockOptions {
        lock_root: Some(file_lock_root_for_cowork_home(&req.cowork_home)),
        ..Default::default()
    };

    let res = with_file_lock_sync(
        &resolved,
        || {
            execute_locked_ops(
                &resolved,
                &req.operations,
                req.expected_file_version.as_ref(),
                &req.cowork_home,
                copy.as_deref(),
            )
        },
        lock_opts,
    );
    if let (Ok(_), [SpreadsheetBatchPatchOperation::Replace { path, .. }]) =
        (&res, &*req.operations)
    {
        spreadsheet_staging::discard(&req.cowork_home, path);
    }

    match res {
        Ok(version) => SpreadsheetEditResult::saved(version),
        Err(fail) => {
            let msg = match fail.index {
                Some(idx) => format!("Operation {} failed: {}", idx + 1, fail.message),
                None => fail.message,
            };
            SpreadsheetEditResult::err(fail.kind, msg)
        }
    }
}

fn execute_locked_ops(
    resolved_path: &Path,
    operations: &[SpreadsheetBatchPatchOperation],
    expected_version: Option<&FileChangeVersion>,
    cowork_home: &Path,
    copy: Option<&Path>,
) -> Result<FileChangeVersion, BatchOpFailure> {
    let (_, source_meta) =
        open_regular_file_nofollow(resolved_path).map_err(|e| BatchOpFailure {
            index: None,
            kind: if e.kind() == std::io::ErrorKind::NotFound {
                "not_found"
            } else {
                "write_error"
            },
            message: e.to_string(),
        })?;
    if let Some(expected) = expected_version {
        let current = file_change_version_from_metadata(&source_meta);
        if current.fingerprint != expected.fingerprint {
            return Err(BatchOpFailure {
                index: None,
                kind: "write_error",
                message: FILE_CHANGED_MESSAGE.to_owned(),
            });
        }
    }
    let source_id = stat_identity(&source_meta);

    let name = resolved_path.to_string_lossy();
    // The changes to an older file go into a new one.
    let kind = match copy {
        Some(_) => SpreadsheetFileKind::to_read(resolved_path),
        None => SpreadsheetFileKind::from_path(resolved_path),
    };
    match kind {
        Some(kind) => run_ops(
            resolved_path,
            kind,
            operations,
            source_id,
            cowork_home,
            copy,
        ),
        None => {
            let msg = match operations.first() {
                _ if sheets::older::has_old_name(&name) => OLD_FILE_MESSAGE,
                Some(SpreadsheetBatchPatchOperation::Format { .. }) => {
                    "Formatting supports XLSX files."
                }
                Some(SpreadsheetBatchPatchOperation::Merge { .. }) => {
                    "Merging supports XLSX files."
                }
                _ => "Editing supports CSV, TSV, XLSX, and XLSM files.",
            };
            Err(BatchOpFailure {
                index: None,
                kind: "unsupported_format",
                message: msg.to_owned(),
            })
        }
    }
}

fn write_file_atomic_checked(
    file_path: &Path,
    data: &[u8],
    source_id: FileStatIdentity,
) -> Result<FileChangeVersion, BatchOpFailure> {
    let parent = file_path.parent().unwrap_or_else(|| Path::new("."));
    let base = file_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("spreadsheet");
    let tmp = parent.join(format!(".{base}.{}.tmp", Uuid::new_v4()));
    let write_res = (|| -> Result<FileChangeVersion, String> {
        if !can_write(file_path) {
            return Err(FILE_READ_ONLY_MESSAGE.to_owned());
        }
        let orig_meta = fs::symlink_metadata(file_path).map_err(|e| e.to_string())?;
        if orig_meta.file_type().is_symlink()
            || !orig_meta.is_file()
            || stat_identity(&orig_meta) != source_id
        {
            return Err(FILE_CHANGED_MESSAGE.to_owned());
        }
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        let mode = orig_meta.permissions().mode() & 0o777;
        #[cfg(unix)]
        opts.mode(mode);
        let mut tmp_file = opts.open(&tmp).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        tmp_file
            .set_permissions(fs::Permissions::from_mode(mode))
            .map_err(|e| e.to_string())?;
        tmp_file.write_all(data).map_err(|e| e.to_string())?;
        let current_meta = fs::symlink_metadata(file_path).map_err(|e| e.to_string())?;
        if current_meta.file_type().is_symlink()
            || !current_meta.is_file()
            || stat_identity(&current_meta) != source_id
        {
            return Err(FILE_CHANGED_MESSAGE.to_owned());
        }
        if !can_write(file_path) {
            return Err(FILE_READ_ONLY_MESSAGE.to_owned());
        }
        // Renaming changes the version, and the open file still is the one that was written.
        fs::rename(&tmp, file_path).map_err(|e| e.to_string())?;
        let written = tmp_file.metadata().map_err(|e| e.to_string())?;
        Ok(file_change_version_from_metadata(&written))
    })();

    write_res.map_err(|message| {
        let _ = fs::remove_file(&tmp);
        BatchOpFailure {
            index: None,
            kind: "write_error",
            message,
        }
    })
}

/// The operation as the sheet engine writes it. Text files keep what was typed as it is.
fn engine_op(
    op: &SpreadsheetBatchPatchOperation,
    is_csv: bool,
    bytes: &[u8],
) -> Result<Value, (&'static str, String)> {
    let only_xlsx = |what: &str| Err(("unsupported_format", format!("{what} XLSX files.")));
    let set = |target: &mut Value, key: &str, value: Option<Value>| {
        if let Some(value) = value {
            target[key] = value;
        }
    };
    let (sheet, mut json) = match op {
        SpreadsheetBatchPatchOperation::Edit { operation } => return Ok(operation.clone()),
        SpreadsheetBatchPatchOperation::Restore { .. }
        | SpreadsheetBatchPatchOperation::Replace { .. } => {
            return Err((
                "parse_error",
                "Restoring a file cannot be combined with other operations.".to_owned(),
            ));
        }
        SpreadsheetBatchPatchOperation::Cell {
            sheet_name,
            address,
            raw_input,
        } => {
            if parse_strict_a1_address(address).is_none() {
                return Err(("parse_error", format!("Invalid cell address: {address}")));
            }
            let value = if is_csv && !raw_input.is_empty() {
                format!("'{raw_input}")
            } else {
                raw_input.clone()
            };
            let op = json!({ "op": "set", "range": address, "value": value, "as_typed": true });
            (sheet_name, op)
        }
        SpreadsheetBatchPatchOperation::Format { .. } if is_csv => {
            return only_xlsx("Formatting supports");
        }
        SpreadsheetBatchPatchOperation::Merge { .. } if is_csv => {
            return only_xlsx("Merging supports");
        }
        SpreadsheetBatchPatchOperation::ColumnWidth { .. } if is_csv => {
            return only_xlsx("Column widths support");
        }
        SpreadsheetBatchPatchOperation::Format {
            sheet_name,
            range,
            style,
        } => {
            let mut op = json!({ "op": "format", "range": range });
            let text = |value: &Option<Option<String>>, none: &str| {
                let value = value.as_ref()?;
                Some(json!(value.as_deref().unwrap_or(none)))
            };
            set(&mut op, "bold", style.bold.map(|b| json!(b == Some(true))));
            set(
                &mut op,
                "italic",
                style.italic.map(|i| json!(i == Some(true))),
            );
            set(&mut op, "align", text(&style.horizontal_align, "general"));
            set(&mut op, "fill", text(&style.fill_color, "none"));
            set(&mut op, "color", text(&style.text_color, "none"));
            set(
                &mut op,
                "number_format",
                text(&style.number_format, "General"),
            );
            let size = match style.font_size {
                None => None,
                Some(Some(size)) => Some(size),
                Some(None) => {
                    let book = sheets::read(bytes, "book.xlsx").map_err(|e| ("parse_error", e))?;
                    Some(book.style(0).font.size.into())
                }
            };
            set(&mut op, "size", size.map(|s| json!(s)));
            (sheet_name, op)
        }
        SpreadsheetBatchPatchOperation::Merge {
            sheet_name,
            range,
            merged,
        } => {
            let op = if *merged { "merge" } else { "unmerge" };
            (sheet_name, json!({ "op": op, "range": range }))
        }
        SpreadsheetBatchPatchOperation::ColumnWidth {
            sheet_name,
            col,
            width_px,
        } => {
            if *col >= MAX_SPREADSHEET_COLS {
                return Err(("parse_error", format!("Invalid column index: {col}")));
            }
            let width = match width_px {
                None => json!("default"),
                Some(px) if px.is_finite() && *px > 0.0 && *px <= MAX_COLUMN_WIDTH_PX => {
                    json!(encode_column_width(*px))
                }
                Some(_) => {
                    let message = format!(
                        "widthPx must be a positive number no greater than {MAX_COLUMN_WIDTH_PX}"
                    );
                    return Err(("parse_error", message));
                }
            };
            let columns = encode_col_name(*col);
            (
                sheet_name,
                json!({ "op": "columns", "columns": columns, "width": width }),
            )
        }
    };
    if !is_csv && let Some(sheet) = sheet {
        json["sheet"] = json!(sheet);
    }
    Ok(json)
}

/// The contents of a restored file, which has to be one of its kind that opens.
fn restored_bytes(
    content: &str,
    name: &str,
    kind: SpreadsheetFileKind,
) -> Result<Vec<u8>, BatchOpFailure> {
    let failed = |message| BatchOpFailure {
        index: Some(0),
        kind: "parse_error",
        message,
    };
    let restored = data_encoding::BASE64
        .decode(content.as_bytes())
        .map_err(|_| failed("content is not Base64.".to_owned()))?;
    let read = sheets::read(&restored, name).map_err(failed)?;
    let is_same = match kind {
        SpreadsheetFileKind::Csv => read.kind == sheets::model::FileKind::Csv,
        SpreadsheetFileKind::Xlsx => is_workbook(&restored),
    };
    if !is_same {
        return Err(failed("content is not a file of this type.".to_owned()));
    }
    Ok(restored)
}

/// Whether the bytes are a workbook of a type that is written, and not of an older one.
fn is_workbook(bytes: &[u8]) -> bool {
    matches!(
        sheets::kind(bytes, "a.xlsx"),
        Ok(sheets::model::FileKind::Xlsx)
    )
}

/// The new contents of the file.
fn patched_bytes(
    bytes: &[u8],
    name: &str,
    output: &str,
    kind: SpreadsheetFileKind,
    operations: &[SpreadsheetBatchPatchOperation],
) -> Result<Vec<u8>, BatchOpFailure> {
    let failed = |index, kind, message| BatchOpFailure {
        index,
        kind,
        message,
    };
    let is_csv = kind == SpreadsheetFileKind::Csv;
    let mut list = Vec::with_capacity(operations.len());
    for (index, op) in operations.iter().enumerate() {
        let op = engine_op(op, is_csv, bytes)
            .map_err(|(kind, message)| failed(Some(index), kind, message))?;
        list.push(op);
    }
    let edited = sheets::edit::parse_ops(&Value::Array(list))
        .and_then(|ops| sheets::convert::edit_file(bytes, name, output, &ops, None));
    let edited = edited.map_err(|message| failed(None, "parse_error", message))?;
    Ok(edited.bytes)
}

/// The contents of a staged file, which has to be a file of the same kind.
fn staged_bytes(
    cowork_home: &Path,
    path: &Path,
    size: u64,
    limit: usize,
    kind: SpreadsheetFileKind,
) -> Result<Vec<u8>, BatchOpFailure> {
    let failed = |message: String| BatchOpFailure {
        index: Some(0),
        kind: "parse_error",
        message,
    };
    if !spreadsheet_staging::is_staged(cowork_home, path) {
        return Err(failed(
            "path is not a file that was prepared for this.".into(),
        ));
    }
    let (bytes, _) = read_bounded_regular_file(path, limit).map_err(|e| failed(e.to_string()))?;
    if bytes.len() as u64 != size {
        return Err(failed("The prepared file is not complete.".into()));
    }
    let is_same = match kind {
        // Any text is a text file.
        SpreadsheetFileKind::Csv => !bytes.starts_with(b"PK"),
        SpreadsheetFileKind::Xlsx => is_workbook(&bytes),
    };
    if !is_same {
        return Err(failed("The prepared file is not of this type.".into()));
    }
    Ok(bytes)
}

fn run_ops(
    file_path: &Path,
    kind: SpreadsheetFileKind,
    operations: &[SpreadsheetBatchPatchOperation],
    source_id: FileStatIdentity,
    cowork_home: &Path,
    copy: Option<&Path>,
) -> Result<FileChangeVersion, BatchOpFailure> {
    let limit = match kind {
        SpreadsheetFileKind::Csv => MAX_CSV_BYTES,
        SpreadsheetFileKind::Xlsx => MAX_OOXML_COMPRESSED_BYTES,
    };
    let target = copy.unwrap_or(file_path);
    let output = target.file_name().unwrap_or_default().to_string_lossy();
    let is_whole = matches!(
        operations,
        [SpreadsheetBatchPatchOperation::Replace { .. }
            | SpreadsheetBatchPatchOperation::Restore { .. }]
    );
    if is_whole && SpreadsheetFileKind::from_path(target) != Some(kind) {
        let message = match kind {
            SpreadsheetFileKind::Csv => "saveAs has to end in .csv or .tsv.",
            SpreadsheetFileKind::Xlsx => "saveAs has to end in .xlsx, or in .xlsm to keep macros.",
        };
        return Err(BatchOpFailure {
            index: None,
            kind: "unsupported_format",
            message: message.to_owned(),
        });
    }
    // The whole file as it was made elsewhere.
    let whole = match operations {
        [SpreadsheetBatchPatchOperation::Replace { path, size }] => {
            Some(staged_bytes(cowork_home, path, *size, limit, kind)?)
        }
        [SpreadsheetBatchPatchOperation::Restore { content }] => {
            Some(restored_bytes(content, &output, kind)?)
        }
        _ => None,
    };
    let write = |bytes: &[u8]| match copy {
        Some(copy) => write_new_file(copy, bytes),
        None => write_file_atomic_checked(file_path, bytes, source_id),
    };
    if let Some(whole) = whole {
        return write(&whole);
    }
    let (bytes, read_meta) =
        read_bounded_regular_file(file_path, limit).map_err(|e| BatchOpFailure {
            index: None,
            kind: if e.kind() == std::io::ErrorKind::InvalidData {
                "parse_error"
            } else {
                "write_error"
            },
            message: e.to_string(),
        })?;
    if stat_identity(&read_meta) != source_id {
        return Err(BatchOpFailure {
            index: None,
            kind: "write_error",
            message: FILE_CHANGED_MESSAGE.to_owned(),
        });
    }
    let name = file_path.file_name().unwrap_or_default().to_string_lossy();
    // An old workbook can have the name of a new one.
    if copy.is_none() && sheets::older::is_old(&bytes, &name) {
        return Err(BatchOpFailure {
            index: None,
            kind: "unsupported_format",
            message: OLD_FILE_MESSAGE.to_owned(),
        });
    }
    write(&patched_bytes(&bytes, &name, &output, kind, operations)?)
}

/// The path of a new file in the folder of another one.
pub fn beside(file: &Path, name: &str) -> Option<PathBuf> {
    let is_name = !name.starts_with('.')
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
        && Path::new(name).file_name().is_some_and(|own| own == name);
    is_name.then(|| file.with_file_name(name))
}

/// Writes a file that does not exist yet. Nothing is left behind when that fails.
fn write_new_file(path: &Path, data: &[u8]) -> Result<FileChangeVersion, BatchOpFailure> {
    let failed = |kind, message: String| BatchOpFailure {
        index: None,
        kind,
        message,
    };
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let staged = path.with_file_name(format!(".{name}.{}.tmp", Uuid::new_v4()));
    let write = || {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staged)?;
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        // Unlike renaming, this never takes the place of another file.
        fs::hard_link(&staged, path)
    };
    let written: std::io::Result<()> = write();
    let _ = fs::remove_file(&staged);
    written.map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => failed(
            "already_exists",
            format!("There is already a file named {name}."),
        ),
        _ => failed("write_error", e.to_string()),
    })?;
    let written = fs::symlink_metadata(path).map_err(|e| failed("write_error", e.to_string()))?;
    Ok(file_change_version_from_metadata(&written))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_bounded_regular_file_enforces_limit_and_rejects_non_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("data.csv");
        fs::write(&file, b"a,b,c").unwrap();

        let (bytes, _) = read_bounded_regular_file(&file, 5).unwrap();
        assert_eq!(bytes, b"a,b,c");

        let err = read_bounded_regular_file(&file, 4).expect_err("oversized file must fail");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);

        assert!(
            read_bounded_regular_file(dir.path(), 1024).is_err(),
            "directory must fail"
        );

        #[cfg(unix)]
        {
            let link = dir.path().join("link.csv");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            assert!(
                read_bounded_regular_file(&link, 1024).is_err(),
                "symlink must be rejected"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn write_file_atomic_checked_preserves_unix_mode_and_rejects_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sheet.csv");
        fs::write(&file, b"old").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        let meta = fs::symlink_metadata(&file).unwrap();
        let id = stat_identity(&meta);

        write_file_atomic_checked(&file, b"new", id).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"new");
        let after = fs::symlink_metadata(&file).unwrap();
        assert_eq!(after.permissions().mode() & 0o777, 0o640);

        // Replacing the file would work, but it is marked read-only.
        fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
        // A superuser may change every file.
        if !can_write(&file) {
            let id = stat_identity(&fs::symlink_metadata(&file).unwrap());
            let refused = write_file_atomic_checked(&file, b"newer", id).unwrap_err();
            assert_eq!(refused.message, FILE_READ_ONLY_MESSAGE);
            assert_eq!(fs::read(&file).unwrap(), b"new");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }

        let target = dir.path().join("target.csv");
        fs::write(&target, b"target").unwrap();
        let link = dir.path().join("sym.csv");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let link_id = stat_identity(&fs::symlink_metadata(&link).unwrap());
        assert!(write_file_atomic_checked(&link, b"evil", link_id).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"target");
    }

    #[test]
    fn engine_operations_change_a_file_and_restore_undoes_them() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let file = root.join("a.xlsx");
        let before = sheets::write::blank_xlsx(&["Data".to_owned()]).unwrap();
        fs::write(&file, &before).unwrap();
        let patch = |operations: Value, version: Option<FileChangeVersion>| {
            patch_spreadsheet_batch(&SpreadsheetBatchPatchRequest {
                cwd: root.clone(),
                cowork_home: root.join("home"),
                file_path: "a.xlsx".into(),
                operations: serde_json::from_value(operations).unwrap(),
                expected_file_version: version,
                save_as: None,
            })
        };
        let edit = json!([
            {"type": "edit", "operation": {"op": "set", "range": "Data!A1", "values": [[2], ["=A1*3"]]}},
            {"type": "columnWidth", "sheetName": "Data", "col": 0, "widthPx": 180},
        ]);
        let SpreadsheetEditResult::Ok { version, .. } = patch(edit, None) else {
            panic!("the edit is valid")
        };
        // The version belongs to what was written, so the next change can build on it.
        assert_eq!(version, read_file_change_version(&file).ok());
        let book = sheets::read(&fs::read(&file).unwrap(), "a.xlsx").unwrap();
        assert_eq!(
            book.sheets[0].cell(1, 0).unwrap().value.as_number(),
            Some(6.0)
        );

        let content = data_encoding::BASE64.encode(&before);
        let undo = json!([{"type": "restore", "content": content}]);
        assert!(patch(undo, version).is_ok());
        assert_eq!(fs::read(&file).unwrap(), before);

        for bad in [
            json!([{"type": "restore", "content": "bm90IGEgd29ya2Jvb2s="}]),
            json!([{"type": "restore", "content": content}, {"type": "merge", "range": "A1:B1", "merged": true}]),
            json!([{"type": "edit", "operation": {"op": "explode"}}]),
        ] {
            assert!(!patch(bad.clone(), None).is_ok(), "{bad}");
        }
        assert_eq!(fs::read(&file).unwrap(), before);
    }

    #[test]
    fn a_new_file_beside_the_old_one_never_replaces_anything() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let before = sheets::write::blank_xlsx(&["Data".to_owned()]).unwrap();
        fs::write(root.join("a.xlsx"), &before).unwrap();
        let save = |save_as: &str| {
            let add = json!([{"type": "edit", "operation": {"op": "change_macros",
                "changes": [{"action": "add", "name": "Module1", "code": "' first"}]}}]);
            let result = patch_spreadsheet_batch(&SpreadsheetBatchPatchRequest {
                cwd: root.clone(),
                cowork_home: root.join("home"),
                file_path: "a.xlsx".into(),
                operations: serde_json::from_value(add).unwrap(),
                expected_file_version: None,
                save_as: Some(save_as.to_owned()),
            });
            match result {
                SpreadsheetEditResult::Ok { version, .. } => Ok(version),
                SpreadsheetEditResult::Err { error, .. } => Err(error.kind),
            }
        };
        for outside in ["../a.xlsm", "/tmp/a.xlsm", "b/a.xlsm", "..", "", ".a.xlsm"] {
            assert_eq!(save(outside), Err("parse_error".to_owned()), "{outside}");
        }
        let version = save("a.xlsm").unwrap();
        let written = root.join("a.xlsm");
        assert_eq!(version, read_file_change_version(&written).ok());
        let new = fs::read(&written).unwrap();
        assert!(sheets::vba::read_project(&new).unwrap().is_some());
        assert_eq!(save("a.xlsm"), Err("already_exists".to_owned()));
        assert!(fs::read(&written).unwrap() == new);
        assert!(fs::read(root.join("a.xlsx")).unwrap() == before);
        let left = fs::read_dir(&root).unwrap().filter(|entry| {
            let name = entry.as_ref().unwrap().file_name();
            name.to_string_lossy().ends_with(".tmp")
        });
        assert_eq!(left.count(), 0);
    }

    #[test]
    fn an_old_workbook_is_saved_as_a_new_one_and_never_written() {
        let old = include_bytes!("../tests/fixtures/workbook.xls").as_slice();
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let home = root.join("home");
        // An old workbook can have the name of a new one.
        for name in ["a.xls", "b.xlsx"] {
            fs::write(root.join(name), old).unwrap();
        }
        let save = |name: &str, operations: Value, save_as: Option<&str>| {
            let result = patch_spreadsheet_batch(&SpreadsheetBatchPatchRequest {
                cwd: root.clone(),
                cowork_home: home.clone(),
                file_path: name.into(),
                operations: serde_json::from_value(operations).unwrap(),
                expected_file_version: None,
                save_as: save_as.map(str::to_owned),
            });
            match result {
                SpreadsheetEditResult::Ok { .. } => Ok(()),
                SpreadsheetEditResult::Err { error, .. } => Err(error.kind),
            }
        };
        let edit =
            json!([{"type": "edit", "operation": {"op": "set", "range": "Sales!C2", "value": 7}}]);
        let new = sheets::older::convert(old, "a.xls").unwrap().unwrap().bytes;
        let whole = json!([{"type": "restore", "content": data_encoding::BASE64.encode(&new)}]);
        for name in ["a.xls", "b.xlsx"] {
            let refused = Err("unsupported_format".to_owned());
            assert_eq!(save(name, edit.clone(), None), refused);
            assert_eq!(
                save(name, edit.clone(), Some("c.xls")),
                Err("parse_error".to_owned())
            );
            assert_eq!(save(name, whole.clone(), Some("c.csv")), refused);
        }
        let first = json!([{"type": "restore", "content": data_encoding::BASE64.encode(old)}]);
        assert_eq!(
            save("a.xls", first, Some("c.xlsx")),
            Err("parse_error".to_owned())
        );
        save("a.xls", edit, Some("edited.xlsx")).unwrap();
        save("a.xls", whole, Some("whole.xlsx")).unwrap();
        let staged = spreadsheet_staging::stage(&home, &new).unwrap();
        let replace = json!([{"type": "replace", "path": staged, "size": new.len()}]);
        assert_eq!(
            save("a.xls", replace.clone(), Some("whole.xlsx")),
            Err("already_exists".to_owned())
        );
        // The prepared file waits for another name.
        save("a.xls", replace, Some("staged.xlsx")).unwrap();
        assert!(!staged.exists());
        for (name, value) in [
            ("edited.xlsx", 7.0),
            ("whole.xlsx", 1234.5),
            ("staged.xlsx", 1234.5),
        ] {
            let book = sheets::read(&fs::read(root.join(name)).unwrap(), name).unwrap();
            let cell = book.sheets[0].cell(1, 2).unwrap();
            assert_eq!(cell.value.as_number(), Some(value), "{name}");
        }
        for name in ["a.xls", "b.xlsx"] {
            assert!(fs::read(root.join(name)).unwrap() == old);
            let read = read_spreadsheet_workbook_snapshot(&SpreadsheetWorkbookRequest {
                cwd: root.clone(),
                file_path: name.into(),
                sheet_name: None,
            });
            let SpreadsheetWorkbookSnapshotResult::Ok { workbook, .. } = read else {
                panic!("{read:?}");
            };
            assert_eq!(workbook.sheets[0].name, "Sales");
            assert!(matches!(
                read_spreadsheet_file_version(&root, name),
                SpreadsheetFileVersionResult::Ok { .. }
            ));
        }
    }

    #[test]
    fn a_prepared_file_takes_the_place_of_the_current_one() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let home = root.join("home");
        let blank = |name: &str| sheets::write::blank_xlsx(&[name.to_owned()]).unwrap();
        let (before, after) = (blank("Old"), blank("New"));
        let replace = |name: &str, path: &Path, size: usize, version| {
            patch_spreadsheet_batch(&SpreadsheetBatchPatchRequest {
                cwd: root.clone(),
                cowork_home: home.clone(),
                file_path: name.into(),
                operations: serde_json::from_value(
                    json!([{"type": "replace", "path": path, "size": size}]),
                )
                .unwrap(),
                expected_file_version: version,
                save_as: None,
            })
        };
        // Workbooks with macros and tab separated text are saved like the usual ones.
        for (name, before, after) in [
            ("a.xlsx", before.clone(), after.clone()),
            ("a.xlsm", before.clone(), after.clone()),
            ("a.tsv", b"a\tb\n".to_vec(), b"a\tc\n".to_vec()),
        ] {
            let file = root.join(name);
            fs::write(&file, &before).unwrap();
            let version = read_file_change_version(&file).ok();
            let staged = spreadsheet_staging::stage(&home, &after).unwrap();
            assert!(!replace(name, &staged, after.len() + 1, None).is_ok());
            let outside = root.join("other.part");
            fs::write(&outside, &after).unwrap();
            assert!(!replace(name, &outside, after.len(), None).is_ok());
            let wrong = if name == "a.tsv" {
                blank("X")
            } else {
                b"a,b\n".to_vec()
            };
            let wrong_file = spreadsheet_staging::stage(&home, &wrong).unwrap();
            assert!(!replace(name, &wrong_file, wrong.len(), None).is_ok());
            assert_eq!(fs::read(&file).unwrap(), before);

            let SpreadsheetEditResult::Ok { version: saved, .. } =
                replace(name, &staged, after.len(), version.clone())
            else {
                panic!("{name} can be replaced")
            };
            assert_eq!(fs::read(&file).unwrap(), after);
            assert_eq!(saved, read_file_change_version(&file).ok());
            assert!(!staged.exists());
            // A file that someone else changed stays as it is, and the prepared one is kept.
            let staged = spreadsheet_staging::stage(&home, &before).unwrap();
            assert!(!replace(name, &staged, before.len(), version).is_ok());
            assert_eq!(fs::read(&file).unwrap(), after);
            assert!(staged.exists());
        }
    }
}
