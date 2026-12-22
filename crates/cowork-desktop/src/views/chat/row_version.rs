//! Memo versions for transcript rows: everything a completed feed row or activity card reads
//! while it builds, hashed so `rune::memo` can reuse the row's subtree across commits.
//!
//! Without them every keystroke, streamed delta or click rebuilt every mounted row (markdown
//! parsing, activity timelines) of the open thread. A row's version must change whenever
//! anything its build reads changes, so each wrapper here hashes the whole item, not a summary.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use cowork_protocol::TurnAttachmentInputPart;
use serde_json::Value;

use crate::state::FeedItem;

use super::model::{displayable_indices, item_id};
use super::state::ChatUiState;

/// Hashes every field of a feed item a row's build can read. Inline attachment payloads hash
/// by length (an item's base64 never changes in place, and hashing megabytes per commit would
/// cost more than the build it skips).
pub struct ItemFp<'a>(pub &'a FeedItem);

impl Hash for ItemFp<'_> {
    fn hash<H: Hasher>(&self, h: &mut H) {
        std::mem::discriminant(self.0).hash(h);
        match self.0 {
            FeedItem::Message {
                id,
                role,
                content,
                client_message_id,
                attachments,
                references,
                citations,
                streaming,
                timestamp_ms,
            } => {
                (
                    id,
                    role,
                    content,
                    client_message_id,
                    streaming,
                    timestamp_ms,
                )
                    .hash(h);
                attachments.len().hash(h);
                for part in attachments {
                    match part {
                        TurnAttachmentInputPart::InlineFile {
                            filename,
                            content_base64,
                            mime_type,
                        } => (0u8, filename, mime_type, content_base64.len()).hash(h),
                        TurnAttachmentInputPart::UploadedFile {
                            filename,
                            path,
                            mime_type,
                        } => (1u8, filename, path, mime_type).hash(h),
                    }
                }
                references.len().hash(h);
                for r in references {
                    (&r.kind, &r.name).hash(h);
                }
                citations.hash(h);
            }
            FeedItem::Reasoning {
                id,
                content,
                mode,
                streaming,
                timestamp_ms,
            } => (id, content, mode, streaming, timestamp_ms).hash(h),
            FeedItem::Tool {
                id,
                tool_name,
                title,
                call_id,
                status,
                input,
                output,
                error,
                diff,
                streaming,
                timestamp_ms,
                completed_at_ms,
                output_truncated,
            } => {
                (id, tool_name, title, call_id, status, error, diff).hash(h);
                (streaming, timestamp_ms, completed_at_ms, output_truncated).hash(h);
                input.hash(h);
                output.hash(h);
            }
            FeedItem::Todos {
                id,
                items,
                timestamp_ms,
            } => (id, items, timestamp_ms).hash(h),
            FeedItem::Log {
                id,
                level,
                message,
                timestamp_ms,
            } => (id, level, message, timestamp_ms).hash(h),
            FeedItem::Error {
                id,
                message,
                code,
                timestamp_ms,
            } => (id, message, code, timestamp_ms).hash(h),
            FeedItem::System {
                id,
                message,
                timestamp_ms,
            } => (id, message, timestamp_ms).hash(h),
        }
    }
}

fn key_matches_prefixed_id(key: &str, prefix: &str, id: &str) -> bool {
    let Some(rest) = key.strip_prefix(prefix) else {
        return false;
    };
    let Some(after) = rest.strip_prefix(id) else {
        return false;
    };
    after.is_empty() || after.starts_with(':')
}

/// Only invalidate the row or trace step whose copy feedback changed.
pub fn row_copied_key<'a>(copied_key: Option<&'a str>, item: &FeedItem) -> Option<&'a str> {
    let key = copied_key?;
    let prefix = match item {
        FeedItem::Message { .. } => "msg:",
        FeedItem::Error { .. } => "err:",
        FeedItem::Reasoning { .. } => "reason:",
        FeedItem::Tool { .. } => "tool:",
        _ => return None,
    };
    key_matches_prefixed_id(key, prefix, item_id(item)).then_some(key)
}

/// Order-independent hash of a set's members.
pub fn set_signature<T: Hash>(items: impl Iterator<Item = T>) -> u64 {
    items
        .map(|item| {
            let mut h = DefaultHasher::new();
            item.hash(&mut h);
            h.finish()
        })
        .fold(0u64, u64::wrapping_add)
}

/// Global disclosure signature used only at the coarse feed-surface memo boundary.
pub fn activity_ui_signature(ui: &ChatUiState) -> u64 {
    let mut h = DefaultHasher::new();
    (
        ui.expanded_activity_groups.len(),
        set_signature(ui.expanded_activity_groups.iter()),
    )
        .hash(&mut h);
    (
        ui.expanded_reasoning_sections.len(),
        set_signature(ui.expanded_reasoning_sections.iter()),
    )
        .hash(&mut h);
    (
        ui.expanded_tool_details.len(),
        set_signature(ui.expanded_tool_details.iter()),
    )
        .hash(&mut h);
    (
        ui.expanded_raw_io.len(),
        set_signature(ui.expanded_raw_io.iter()),
    )
        .hash(&mut h);
    (
        ui.tool_diff_rev.len(),
        set_signature(ui.tool_diff_rev.iter()),
    )
        .hash(&mut h);
    h.finish()
}

fn hash_reasoning_ui<H: Hasher>(ui: &ChatUiState, id: &str, h: &mut H) {
    if ui.expanded_reasoning_sections.is_empty() {
        0u8.hash(h);
        return;
    }
    let prefix = format!("reason:{id}:");
    let sig = set_signature(
        ui.expanded_reasoning_sections
            .iter()
            .filter(|k| k.starts_with(&prefix)),
    );
    sig.hash(h);
}

/// Both the whole card and an individually memoized step read these disclosure states.
pub fn hash_activity_item_ui(ui: &ChatUiState, item: &FeedItem, h: &mut impl Hasher) {
    match item {
        FeedItem::Reasoning { id, .. } => hash_reasoning_ui(ui, id, h),
        FeedItem::Tool { id, tool_name, .. } => {
            ui.expanded_tool_details.get(id).hash(h);
            ui.expanded_raw_io.contains(id).hash(h);
            ui.tool_diff_rev.get(id).hash(h);
            if cowork_protocol::code_mode::is_code_mode_tool_name(tool_name) {
                ui.expanded_raw_io.contains(&format!("{id}:script")).hash(h);
                if !ui.expanded_tool_details.is_empty()
                    || !ui.expanded_raw_io.is_empty()
                    || !ui.tool_diff_rev.is_empty()
                {
                    let prefix = format!("{id}:step:");
                    set_signature(
                        ui.expanded_tool_details
                            .iter()
                            .filter(|(k, _)| k.starts_with(&prefix)),
                    )
                    .hash(h);
                    set_signature(ui.expanded_raw_io.iter().filter(|k| k.starts_with(&prefix)))
                        .hash(h);
                    set_signature(
                        ui.tool_diff_rev
                            .iter()
                            .filter(|(k, _)| k.starts_with(&prefix)),
                    )
                    .hash(h);
                }
            }
        }
        _ => {}
    }
}

/// Returns whether a feed item may render KaTeX formulas.
pub fn item_has_math(item: &FeedItem) -> bool {
    match item {
        FeedItem::Message { content, .. } | FeedItem::Reasoning { content, .. } => {
            content.contains("$$")
        }
        _ => false,
    }
}

/// Returns whether a feed item may render inline or attached images.
pub fn item_has_images(item: &FeedItem) -> bool {
    match item {
        FeedItem::Message {
            content,
            attachments,
            ..
        } => !attachments.is_empty() || markdown_has_images(content),
        FeedItem::Reasoning { content, .. } => markdown_has_images(content),
        FeedItem::Tool { .. } => tool_has_images(item),
        _ => false,
    }
}

fn markdown_has_images(content: &str) -> bool {
    content.contains("![") || super::genui::may_have_ui_fence(content)
}

/// Whether a tool step's opened detail may show a decoded image: images in its output, or the
/// image file a read step opened.
fn tool_has_images(item: &FeedItem) -> bool {
    let FeedItem::Tool {
        tool_name,
        input,
        output,
        ..
    } = item
    else {
        return false;
    };
    output
        .as_ref()
        .and_then(|o| o.get("images"))
        .and_then(Value::as_array)
        .is_some_and(|images| !images.is_empty())
        || super::model::image_read_path(tool_name, input).is_some()
}

fn sample_str_bytes(s: &str) -> (&[u8], &[u8]) {
    let b = s.as_bytes();
    (&b[..b.len().min(32)], &b[b.len().saturating_sub(32)..])
}

fn hash_value_shallow<H: Hasher>(v: &Value, h: &mut H) {
    std::mem::discriminant(v).hash(h);
    match v {
        Value::Null => {}
        Value::Bool(b) => b.hash(h),
        Value::Number(n) => n.hash(h),
        Value::String(s) => (s.len(), s.as_ptr() as usize).hash(h),
        Value::Array(a) => (a.len(), a.as_ptr() as usize).hash(h),
        Value::Object(m) => m.len().hash(h),
    }
}

/// O(1) sanity guard for a feed item (discriminant, id, lengths/ptrs, status/streaming) paired
/// with `item_rev` so direct unit-test field mutations cannot alias an unchanged revision.
fn quick_item_guard<H: Hasher>(item: &FeedItem, h: &mut H) {
    std::mem::discriminant(item).hash(h);
    match item {
        FeedItem::Message {
            id,
            role,
            content,
            attachments,
            references,
            citations,
            streaming,
            timestamp_ms,
            ..
        } => {
            (
                id.as_str(),
                role,
                content.len(),
                content.as_ptr() as usize,
                sample_str_bytes(content),
                attachments.len(),
                attachments.as_ptr() as usize,
                references.len(),
                citations.len(),
                citations.as_ptr() as usize,
                streaming,
                timestamp_ms,
            )
                .hash(h);
        }
        FeedItem::Reasoning {
            id,
            content,
            mode,
            streaming,
            timestamp_ms,
        } => {
            (
                id.as_str(),
                content.len(),
                content.as_ptr() as usize,
                sample_str_bytes(content),
                mode.as_str(),
                streaming,
                timestamp_ms,
            )
                .hash(h);
        }
        FeedItem::Tool {
            id,
            tool_name,
            title,
            status,
            input,
            output,
            error,
            diff,
            streaming,
            timestamp_ms,
            completed_at_ms,
            output_truncated,
            ..
        } => {
            (
                id.as_str(),
                tool_name.as_str(),
                title.as_deref(),
                status,
                error.as_deref(),
                diff.as_ref().map(|d| (d.len(), d.as_ptr() as usize)),
                streaming,
                timestamp_ms,
                completed_at_ms,
                output_truncated,
            )
                .hash(h);
            hash_value_shallow(input, h);
            output.is_some().hash(h);
            if let Some(out) = output {
                hash_value_shallow(out, h);
            }
        }
        FeedItem::Todos {
            id,
            items,
            timestamp_ms,
        } => (id.as_str(), items.len(), timestamp_ms).hash(h),
        FeedItem::Log {
            id,
            level,
            message,
            timestamp_ms,
        } => (
            id.as_str(),
            level.as_str(),
            message.len(),
            message.as_ptr() as usize,
            timestamp_ms,
        )
            .hash(h),
        FeedItem::Error {
            id,
            message,
            code,
            timestamp_ms,
        } => (
            id.as_str(),
            code.as_deref(),
            message.len(),
            message.as_ptr() as usize,
            timestamp_ms,
        )
            .hash(h),
        FeedItem::System {
            id,
            message,
            timestamp_ms,
        } => (
            id.as_str(),
            message.len(),
            message.as_ptr() as usize,
            timestamp_ms,
        )
            .hash(h),
    }
}

/// Resolves the per-item revision for `feed[idx]`, returning `0` when `item_revs` is unpopulated
/// or out of sync with `feed` (triggering full structural hashing fallback).
pub fn resolve_item_rev(feed: &[FeedItem], item_revs: &[u64], idx: usize) -> u64 {
    if item_revs.len() == feed.len() {
        item_revs.get(idx).copied().unwrap_or(0)
    } else {
        0
    }
}

/// Hashes a single `FeedItem` in O(1) using `(item_rev, quick_item_guard)` when `item_rev != 0`,
/// falling back to full content + JSON `ItemFp` hashing when `item_rev == 0`.
pub fn hash_feed_item_or_rev<H: Hasher>(item: &FeedItem, item_rev: u64, h: &mut H) {
    if item_rev != 0 {
        (1u8, item_rev).hash(h);
        quick_item_guard(item, h);
    } else {
        0u8.hash(h);
        ItemFp(item).hash(h);
    }
}

/// Fast fingerprint of `feed` used by the outer `chat-feed-surface` memo.
/// Revisioned threads need no history scan. Without revisions, hash the rows the view can
/// render, their positions (virtual rows retain indices), and the count shown by the pager.
pub fn feed_fast_signature(
    feed: &[FeedItem],
    feed_rev: u64,
    item_revs: &[u64],
    developer_mode: bool,
    visible_count: usize,
) -> u64 {
    let mut h = DefaultHasher::new();
    (feed.len(), feed.as_ptr() as usize).hash(&mut h);
    if feed_rev != 0 && item_revs.len() == feed.len() {
        (1u8, feed_rev).hash(&mut h);
        if let Some(first) = feed.first() {
            (item_revs[0], item_id(first)).hash(&mut h);
            quick_item_guard(first, &mut h);
        }
        let tail_start = feed.len().saturating_sub(4);
        for (idx, item) in feed.iter().enumerate().skip(tail_start) {
            item_revs[idx].hash(&mut h);
            quick_item_guard(item, &mut h);
        }
        return h.finish();
    }
    0u8.hash(&mut h);
    let mut items = displayable_indices(feed, developer_mode);
    for index in items.by_ref().take(visible_count.max(1)) {
        index.hash(&mut h);
        ItemFp(&feed[index]).hash(&mut h);
    }
    items.count().hash(&mut h);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fp(v: &impl Hash) -> u64 {
        let mut h = DefaultHasher::new();
        v.hash(&mut h);
        h.finish()
    }

    fn tool(output: Value) -> FeedItem {
        FeedItem::Tool {
            id: "t1".into(),
            tool_name: "read".into(),
            title: None,
            call_id: None,
            status: crate::state::ToolRunStatus::Completed,
            input: serde_json::json!({ "path": "a.rs" }),
            output: Some(output),
            error: None,
            diff: None,
            streaming: false,
            timestamp_ms: 1,
            completed_at_ms: Some(2),
            output_truncated: false,
        }
    }

    #[test]
    fn tool_fingerprint_sees_nested_output_changes() {
        let a = tool(serde_json::json!({ "lines": ["x", "y"] }));
        let b = tool(serde_json::json!({ "lines": ["x", "z"] }));
        assert_ne!(fp(&ItemFp(&a)), fp(&ItemFp(&b)));
        assert_eq!(fp(&ItemFp(&a)), fp(&ItemFp(&a.clone())));
    }

    #[test]
    fn unversioned_feed_tracks_nested_changes_when_the_row_is_visible() {
        let mut feed_a = vec![
            tool(serde_json::json!({ "nested": { "score": 1.25 } })),
            tool(serde_json::json!({ "ok": true })),
            tool(serde_json::json!({ "ok": true })),
            tool(serde_json::json!({ "ok": true })),
            tool(serde_json::json!({ "ok": true })),
            tool(serde_json::json!({ "ok": true })),
        ];
        let paged = feed_fast_signature(&feed_a, 0, &[], false, 5);
        let expanded = feed_fast_signature(&feed_a, 0, &[], false, 6);
        if let FeedItem::Tool { output, .. } = &mut feed_a[0] {
            *output = Some(serde_json::json!({ "nested": { "score": 2.75 } }));
        }
        assert_eq!(paged, feed_fast_signature(&feed_a, 0, &[], false, 5));
        assert_ne!(expanded, feed_fast_signature(&feed_a, 0, &[], false, 6));
    }

    #[test]
    fn item_has_images_detects_genui_image_and_gallery_blocks() {
        assert!(markdown_has_images("~~~  ui card\n{}\n~~~"));
        assert!(!markdown_has_images(
            "The UI is quick.\n```rust\nbuild();\n```"
        ));
        let ui_img = FeedItem::Message {
            id: "m1".into(),
            role: crate::state::FeedMessageRole::Assistant,
            content: "```ui\n{\"type\":\"image\",\"src\":\"./diagram.png\",\"alt\":\"Arch\"}\n```"
                .into(),
            client_message_id: None,
            attachments: Vec::new(),
            references: Vec::new(),
            citations: Vec::new(),
            streaming: false,
            timestamp_ms: 1,
        };
        let ui_gallery = FeedItem::Reasoning {
            id: "r1".into(),
            content: "~~~ui\n{\"type\":\"gallery\",\"images\":[{\"src\":\"./a.png\"}]}\n~~~".into(),
            mode: "full".into(),
            streaming: false,
            timestamp_ms: 2,
        };
        let plain = FeedItem::Message {
            id: "m2".into(),
            role: crate::state::FeedMessageRole::Assistant,
            content: "Plain text without images".into(),
            client_message_id: None,
            attachments: Vec::new(),
            references: Vec::new(),
            citations: Vec::new(),
            streaming: false,
            timestamp_ms: 3,
        };
        assert!(item_has_images(&ui_img));
        assert!(item_has_images(&ui_gallery));
        assert!(!item_has_images(&plain));
    }
}
