mod chart;
use cowork_visualization::{
    MAX_HEIGHT, MAX_HTML_BYTES, MAX_TITLE_BYTES, MIN_HEIGHT, prepare_document, svg as render,
};

use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::path::Path;

use async_trait::async_trait;
use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use cowork_inference::{MediaKind, MediaSource, ToolResultPart};
use data_encoding::BASE64;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::context::{
    BuiltinTool, ToolError, ToolExecutionContext, ToolOutput, ToolResult,
    assert_write_path_allowed, normalize_and_validate_args,
};
use crate::fs_tools::model_supports_image_input;
use crate::mutation::{assert_can_mutate, authorize_file_change, with_cancellable_file_lock};

pub(crate) struct VisualizeTool;

#[async_trait]
impl BuiltinTool for VisualizeTool {
    fn name(&self) -> &str {
        "visualize"
    }

    fn description(&self) -> &str {
        "Render a visualization inline in the conversation. Use html for real, self-contained HTML5 documents or fragments (HTML, CSS, Flexbox/Grid, JavaScript, Canvas/WebGL, SVG, interactive controls, diagrams, dashboards, calculators, simulations, tables, and custom charts); they run inside a sandboxed offline browser view with no external network access. Use chart as a quick shorthand for simple interactive line and bar charts with point inspection and series toggles. Supply exactly one of html or chart. Place the exact returned [## visualization <id>] marker anywhere in your response, on its own line where practical. In codeMode, return await tools.visualize(...) directly to see any preview."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object", "additionalProperties": false,
            "properties": {
                "html": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_HTML_BYTES,
                    "description": concat!(
                        "Self-contained HTML5 document (<!doctype html>...) or fragment (with inline <style>, <script>, <canvas>, <svg>, forms, tables, etc.). ",
                        "Rendered live in a sandboxed, offline OS WebView (no external URLs, CDNs, fetch, localStorage, popups, or alerts; inline scripts/styles, data: and blob: media work). ",
                        "Respect light/dark mode (color-scheme: light dark, prefers-color-scheme, and document.documentElement.dataset.theme / 'cowork:theme' events). ",
                        "Design responsively for a chat column and avoid height: 100vh lock-ins unless pairing with an explicit height. ",
                        "Maximum 512 KiB UTF-8."
                    )
                },
                "chart": {
                    "type": "object", "additionalProperties": false,
                    "description": "Quick shorthand for a native interactive line or bar chart. Use short labels and one numeric value per label in every series.",
                    "properties": {
                        "kind": {"type":"string", "enum":["line","bar"]},
                        "title": {"type":"string", "maxLength":100},
                        "unit": {"type":"string", "maxLength":16},
                        "target": {"type":"number","description":"Optional horizontal reference line."},
                        "labels": {"type":"array", "minItems":1, "maxItems":100, "items":{"type":"string","maxLength":40}},
                        "series": {"type":"array","minItems":1,"maxItems":6,"items":{
                            "type":"object","additionalProperties":false,
                            "properties":{"name":{"type":"string","maxLength":32},"values":{"type":"array","items":{"type":"number"}}},
                            "required":["name","values"]
                        }}
                    }, "required":["kind","title","labels","series"]
                },
                "title": {
                    "type": "string",
                    "maxLength": MAX_TITLE_BYTES,
                    "description": "Optional short single-line title shown in the visualization header (up to 256 UTF-8 bytes)."
                },
                "height": {
                    "type": "integer",
                    "minimum": MIN_HEIGHT,
                    "maximum": MAX_HEIGHT,
                    "description": "Optional initial inline viewport height in CSS pixels (120–1200, default 420). The viewer also auto-sizes inline content up to 1200 px and supports expanding to full window."
                }
            }
        })
    }

    async fn execute(
        &self,
        raw: Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        for (key, limit) in [("html", MAX_HTML_BYTES), ("title", MAX_TITLE_BYTES)] {
            if raw
                .get(key)
                .and_then(Value::as_str)
                .is_some_and(|s| s.len() > limit)
            {
                return Err(ToolError::InvalidArguments(format!(
                    "{key} exceeds {limit} UTF-8 bytes"
                )));
            }
        }
        let mut args = normalize_and_validate_args(&self.input_schema(), &raw)?;
        let chart = args.remove("chart").filter(|v| !v.is_null());
        let html = args.remove("html").filter(|v| !v.is_null());
        let height = args
            .get("height")
            .and_then(Value::as_u64)
            .map(|h| u32::try_from(h).map_err(|_| "height out of range"))
            .transpose()
            .map_err(|e| ToolError::InvalidArguments(e.to_owned()))?;
        let title_owned = args.get("title").and_then(Value::as_str).map(str::to_owned);
        assert_can_mutate(ctx, self.name(), &ctx.working_directory)?;
        let (artifact, preview) = tokio::task::spawn_blocking(move || match (chart, html) {
            (Some(value), None) => {
                let spec = serde_json::from_value(value).map_err(|e| e.to_string())?;
                chart::render(spec).map(|(doc, png)| (doc, Some(png)))
            }
            (None, Some(Value::String(raw_html))) => {
                prepare_document(&raw_html, title_owned.as_deref(), height)
                    .map(|doc| (doc.into_bytes(), None))
            }
            _ => Err("Provide exactly one of html or chart".to_owned()),
        })
        .await
        .map_err(|e| ToolError::Execution(e.to_string()))?
        .map_err(ToolError::InvalidArguments)?;

        let id = hex::encode(Sha256::digest(&artifact));
        let rel = cowork_protocol::visualization_html_path(&id)
            .expect("SHA-256 is 64 lowercase hex digits");
        let rel_path = Path::new(&rel);
        let path = ctx.working_directory.join(rel_path);
        // Pin the workspace before a potentially asynchronous approval prompt. Unlike an
        // ordinary write, the artifact directory and file may never be aliases, even in YOLO.
        let root = Dir::open_ambient_dir(&ctx.working_directory, cap_std::ambient_authority())
            .map_err(store_error)?;
        if !cowork_config::paths::is_confined_below(&ctx.working_directory, &path) {
            return Err(ToolError::PathDenied(
                "Visualization path must not traverse links".into(),
            ));
        }
        let expected = std::fs::canonicalize(&ctx.working_directory)
            .map_err(store_error)?
            .join(rel_path);
        let authorized = authorize_file_change(&path, ctx, self.name()).await?;
        if authorized != expected {
            return Err(ToolError::PathDenied(
                "Visualization destination changed".into(),
            ));
        }
        let parent = rel_path
            .parent()
            .expect("visualization has a directory")
            .to_owned();
        let name = rel_path
            .file_name()
            .expect("visualization has a filename")
            .to_owned();
        let worker_ctx = ctx.clone();
        let byte_len = artifact.len();
        tokio::task::spawn_blocking(move || {
            let root_id = directory_id(&root)?;
            let check = || {
                assert_can_mutate(&worker_ctx, "visualize", &path)?;
                let current_root = Dir::open_ambient_dir(
                    &worker_ctx.working_directory,
                    cap_std::ambient_authority(),
                )
                .map_err(store_error)?;
                if directory_id(&current_root)? != root_id
                    || assert_write_path_allowed(&path, &worker_ctx)? != authorized
                {
                    return Err(ToolError::PathDenied(
                        "Visualization destination changed".into(),
                    ));
                }
                Ok(())
            };
            with_cancellable_file_lock(&authorized, &worker_ctx.lock_root, &worker_ctx, || {
                check()?;
                match root.create_dir(&parent) {
                    Err(e) if e.kind() != io::ErrorKind::AlreadyExists => {
                        return Err(store_error(e));
                    }
                    _ => {}
                }
                let dir = root.open_dir_nofollow(&parent).map_err(store_error)?;
                let dir_id = directory_id(&dir)?;
                let check_binding = || {
                    check()?;
                    let current = root.open_dir_nofollow(&parent).map_err(store_error)?;
                    if directory_id(&current)? != dir_id {
                        return Err(ToolError::PathDenied(
                            "Visualization directory changed".into(),
                        ));
                    }
                    Ok(())
                };
                persist(&dir, &name, &artifact, check_binding)?;
                check_binding()?;
                Ok(())
            })
        })
        .await
        .map_err(|e| ToolError::Execution(e.to_string()))??;

        let title = args
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut text = match title {
            Some(title) => format!("{title}\n[## visualization {id}]"),
            None => format!("[## visualization {id}]"),
        };
        let Some(preview) = preview else {
            text.push_str(&format!(
                "\nSaved HTML visualization to {rel} ({byte_len} bytes). Renders live in a sandboxed browser view when embedded."
            ));
            return Ok(ToolOutput::Text(text));
        };
        if !model_supports_image_input(ctx) {
            text.push_str("\nSaved. This model does not support image previews.");
            return Ok(ToolOutput::Text(text));
        }
        Ok(ToolOutput::Content(vec![
            ToolResultPart::Text { text },
            ToolResultPart::Media {
                kind: MediaKind::Image,
                source: MediaSource::Base64 {
                    mime_type: "image/png".into(),
                    data: BASE64.encode(&preview),
                },
            },
        ]))
    }
}

fn directory_id(dir: &Dir) -> ToolResult<(u64, u64)> {
    let meta = dir.dir_metadata().map_err(store_error)?;
    Ok((meta.dev(), meta.ino()))
}

fn store_error(e: io::Error) -> ToolError {
    ToolError::Execution(format!("Cannot store visualization: {e}"))
}

// Compare without trusting the existing file's length as an allocation bound, following
// symlinks, blocking on a FIFO, or accepting an alias to a file outside the workspace.
fn matches_existing(dir: &Dir, name: &OsStr, bytes: &[u8]) -> io::Result<bool> {
    let mut opts = OpenOptions::new();
    opts.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK);
    }
    let mut file = match dir.open_with(name, &opts) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    let mismatch = || {
        io::Error::other(
            "artifact is not the original, unlinked visualization; refusing to overwrite it",
        )
    };
    if !meta.is_file() || meta.nlink() != 1 || meta.len() != bytes.len() as u64 {
        return Err(mismatch());
    }
    let mut buf = [0u8; 8192];
    for chunk in bytes.chunks(buf.len()) {
        let block = &mut buf[..chunk.len()];
        file.read_exact(block)?;
        if block != chunk {
            return Err(mismatch());
        }
    }
    Ok(true)
}

fn persist(
    dir: &Dir,
    name: &OsStr,
    bytes: &[u8],
    check: impl Fn() -> ToolResult<()>,
) -> ToolResult<()> {
    if matches_existing(dir, name, bytes).map_err(store_error)? {
        return Ok(());
    }
    let stage = format!(".cowork-stage-{}.tmp", Uuid::new_v4());
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = dir.open_with(&stage, &opts).map_err(store_error)?;
    let publish = (|| {
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(store_error)?;
        check()?;
        // Unlike rename, linking the staged file cannot clobber an existing entry.
        match dir.hard_link(&stage, dir, name) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => Err(store_error(e)),
            _ => Ok(()),
        }
    })();
    drop(file);
    let cleanup = dir.remove_file(&stage);
    publish?;
    cleanup.map_err(store_error)?;
    if !matches_existing(dir, name, bytes).map_err(store_error)? {
        return Err(ToolError::Execution(
            "Visualization disappeared during publication".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
