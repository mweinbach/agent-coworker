//! Editable Word paragraphs and PowerPoint text blocks. Block IDs are scoped to
//! the exact archive revision returned by the workspace. A slide editor works on
//! the whole presentation instead.
use crate::file_change::FileChangeVersion;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OfficeRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Half-open UTF-8 byte offsets in the updated text.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OfficeRange {
    pub start: usize,
    pub end: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub underline: Option<bool>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OfficeChange {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub underline: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ranges: Vec<OfficeRange>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OfficeBlock {
    pub id: String,
    pub page: usize,
    pub label: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ranges: Vec<OfficeRange>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rect: Option<OfficeRect>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OfficeContent {
    pub kind: String,
    pub page_count: usize,
    pub blocks: Vec<OfficeBlock>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OfficeOpenParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub path: String,
    /// Asks for the whole presentation in `file` in place of its text blocks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_file: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OfficeSaveParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub path: String,
    pub expected_file_version: FileChangeVersion,
    pub changes: Vec<OfficeChange>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slide_order: Option<Vec<usize>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub save_as: Option<String>,
    /// The edited presentation as base64, in place of `changes` and `slide_order`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OfficeSnapshot {
    pub ok: bool,
    pub path: String,
    pub version: FileChangeVersion,
    #[serde(flatten)]
    pub content: OfficeContent,
    /// The file as base64, when `include_file` asked for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}
