mod chart;
use cowork_visualization::{Event, MAX_HTML_BYTES, Script, svg as render};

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
    assert_visualization_write_path_allowed, normalize_and_validate_args,
};
use crate::fs_tools::model_supports_image_input;
use crate::mutation::{
    assert_can_mutate, authorize_visualization_change, with_cancellable_file_lock,
};

const MAX_TITLE_BYTES: usize = 256;

pub(crate) struct VisualizeTool;

#[async_trait]
impl BuiltinTool for VisualizeTool {
    fn name(&self) -> &str {
        "visualize"
    }

    fn description(&self) -> &str {
        "Use chart for interactive line and bar charts with point inspection, series toggles and an expanded view. Use javascript for custom interactive graphics, simulations, calculators and animations. Use html for static SVG diagrams and illustrations (call visualize directly with pure <svg> markup; no need to wrap it in codeMode or <!DOCTYPE html>). Supply exactly one of chart, javascript or html. Inspect the returned image and place its exact [## visualization …] marker anywhere in your response, on its own line where practical. In codeMode, return await tools.visualize(...) directly to see the preview."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object", "additionalProperties": false,
            "properties": {
                "chart": {
                    "type": "object", "additionalProperties": false,
                    "description": "An interactive chart. Use short labels and one numeric value per label in every series.",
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
                "javascript": {"type":"string", "minLength":1, "maxLength":cowork_visualization::MAX_SCRIPT_BYTES,
                    "description":concat!(
                        "JavaScript function BODY returning an SVG fragment string or {svg, caption, animate}. No outer svg tag. ",
                        "Inputs: width=720, height=360, dark (boolean), state (mutable JSON object, initially {}), event. ",
                        "event.type is init, move or click (x,y in logical coordinates), leave, key (key is ArrowLeft/Right/Up/Down or Enter), or tick (dt seconds while playing). ",
                        "Use state for all persistence. Return animate:true for Play/Pause. Put concise guidance and current values in caption. ",
                        "Use SVG shapes/text/paths with quoted attributes, contrasting fills and no external content. Example: ",
                        r#"if(event.type==='click') state.x=event.x; return {svg:'<circle cx="'+(state.x??360)+'" cy="180" r="40" fill="teal"/>',caption:'Click to move'}; "#,
                        "No DOM, imports, timers, host APIs or network. 32 KiB source, 16 KiB state, 100 ms per event."
                    )},
                "html": {"type":"string", "minLength":1, "maxLength":MAX_HTML_BYTES,
                    "description":concat!(
                        "Pure, well-formed <svg> markup (not <!DOCTYPE html> or arbitrary HTML pages), optionally wrapped in <figure>. ",
                        "Call visualize directly for static SVG diagrams; no need to wrap markup inside codeMode. ",
                        "Set width/height (each ≤1600, at most 1.2M pixels) or viewBox. ",
                        "Design for a chat column. For example, use 1440×720 with viewBox=\"0 0 720 360\", labels around 14 viewBox units, ",
                        "a solid background and strong text contrast. Leave margins for edge labels, show units and highlight the key comparison. ",
                        "Supported: <g>, shapes (<rect>, <circle>, <ellipse>, <line>, <polyline>, <polygon>, <path>), <text>/<tspan>, <title>, <desc>, ",
                        "translate/rotate transforms, inline style or <style> with tag, .class and #id selectors, ",
                        "and <defs> containing local gradients (<linearGradient>/<radialGradient>/<stop>) or local filters ",
                        "(<filter> with <feDropShadow>, <feGaussianBlur>, <feOffset>, <feMerge>/<feMergeNode>, <feFlood>, <feComposite>, <feColorMatrix>, <feBlend>; stdDeviation ≤64). ",
                        "Unsupported: <script>, <image>, <foreignObject>, <use>, <marker>, <clipPath>, <mask>, <pattern>, ",
                        "<feImage>, <feTurbulence>, <feDisplacementMap>, <feConvolveMatrix>, <feMorphology>, lighting filters, ",
                        "scale/matrix transforms, CSS @import/@font-face/at-rules, event handlers, browser layout, external resources or URLs. ",
                        "Maximum 64 KiB UTF-8."
                    )},
                "title": {"type":"string", "maxLength":MAX_TITLE_BYTES, "description":"Optional short description of the visualization (up to 256 UTF-8 bytes)."}
            }
        })
    }

    async fn execute(
        &self,
        raw: Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        for (key, limit) in [
            ("javascript", cowork_visualization::MAX_SCRIPT_BYTES),
            ("html", MAX_HTML_BYTES),
            ("title", MAX_TITLE_BYTES),
        ] {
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
        let javascript = args.remove("javascript").filter(|v| !v.is_null());
        let scripted = javascript.is_some();
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Interactive visualization")
            .to_owned();
        assert_can_mutate(ctx, self.name(), &ctx.working_directory)?;
        let (artifact, preview) =
            tokio::task::spawn_blocking(move || match (chart, html, javascript) {
                (None, None, Some(Value::String(javascript))) => {
                    let script = Script { javascript, title };
                    let preview = script.frame(&json!({}), Event::Init, false)?.png()?;
                    let bytes = serde_json::to_vec(&script).map_err(|e| e.to_string())?;
                    Ok((bytes, Some(preview)))
                }
                (Some(value), None, None) => {
                    let spec = serde_json::from_value(value).map_err(|e| e.to_string())?;
                    chart::render(spec).map(|(doc, png)| (doc, Some(png)))
                }
                (None, Some(Value::String(svg)), None) => {
                    render::render(&svg).map(|png| (png, None))
                }
                _ => Err("Provide exactly one of chart, javascript or html".to_owned()),
            })
            .await
            .map_err(|e| ToolError::Execution(e.to_string()))?
            .map_err(ToolError::InvalidArguments)?;
        let id = hex::encode(Sha256::digest(&artifact));
        let rel = if scripted {
            Script::path(&id)
        } else if preview.is_some() {
            cowork_protocol::chart::path(&id)
        } else {
            cowork_protocol::visualization_path(&id)
        }
        .expect("SHA-256 is 64 lowercase hex digits");
        let rel = Path::new(&rel);
        let path = ctx.working_directory.join(rel);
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
            .join(rel);
        let authorized = authorize_visualization_change(&path, ctx, self.name()).await?;
        if authorized != expected {
            return Err(ToolError::PathDenied(
                "Visualization destination changed".into(),
            ));
        }
        let parent = rel
            .parent()
            .expect("visualization has a directory")
            .to_owned();
        let name = rel
            .file_name()
            .expect("visualization has a filename")
            .to_owned();
        let worker_ctx = ctx.clone();
        let artifact = tokio::task::spawn_blocking(move || {
            let root_id = directory_id(&root)?;
            let check = || {
                assert_can_mutate(&worker_ctx, "visualize", &path)?;
                let current_root = Dir::open_ambient_dir(
                    &worker_ctx.working_directory,
                    cap_std::ambient_authority(),
                )
                .map_err(store_error)?;
                if directory_id(&current_root)? != root_id
                    || assert_visualization_write_path_allowed(&path, &worker_ctx)? != authorized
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
                Ok(artifact)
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
                    data: BASE64.encode(preview.as_deref().unwrap_or(&artifact)),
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
