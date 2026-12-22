//! Pictures, other workbooks, and data for pivot tables that spreadsheet operations name.

use std::path::Path;

use cowork_office::sheets::edit::{DrawingClip, Which, link_address};
use cowork_office::sheets::read;
use serde_json::{Map, Value, json};

use super::with_file;
use crate::context::{ToolError, ToolExecutionContext, ToolResult, resolve_tool_path};

/// Files of one call together.
const MAX_BYTES: usize = 200 * 1024 * 1024;

/// Puts the contents of the named files into the operations, with the same checks as for any other
/// file. `output` is the file that will hold the result.
pub(super) async fn embed(
    ctx: &ToolExecutionContext,
    args: &mut Map<String, Value>,
    output: &str,
) -> ToolResult<()> {
    let Some(operations) = args.get_mut("operations").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    let output = resolve_tool_path(output, &ctx.working_directory)?;
    let mut total = 0;
    for op in operations {
        let (field, is_whole) = match op["op"].as_str() {
            Some("add_picture") => ("path", true),
            Some("refresh_pivot") => ("from_file", true),
            Some("copy_drawing") => ("from_file", false),
            _ => continue,
        };
        let Some(path) = op[field].as_str().map(str::to_owned) else {
            continue;
        };
        if !is_whole && resolve_tool_path(&path, &ctx.working_directory)? == output {
            // A copy within the workbook needs nothing from outside.
            op.as_object_mut().map(|op| op.remove(field));
            continue;
        }
        let size = if is_whole {
            let (size, data) = with_file(ctx, &path, |bytes, _| {
                Ok((bytes.len(), data_encoding::BASE64.encode(&bytes)))
            })
            .await?;
            op["data"] = data.into();
            if field == "from_file" {
                let name = Path::new(&path).file_name().unwrap_or_default();
                op[field] = name.to_string_lossy().into();
            }
            size
        } else {
            let (asked, output) = (op.clone(), output.clone());
            let (size, pasted) = with_file(ctx, &path, move |bytes, source| {
                Ok((bytes.len(), pasted(&bytes, source, &output, &asked)?))
            })
            .await?;
            *op = pasted;
            size
        };
        total += size;
        if total > MAX_BYTES {
            return Err(ToolError::Execution(
                "The files are larger than 200 MiB together. Use smaller ones, or make several calls."
                    .into(),
            ));
        }
    }
    Ok(())
}

/// A copy from another workbook as the operation that puts it down.
fn pasted(bytes: &[u8], source: &Path, output: &Path, op: &Value) -> Result<Value, String> {
    let name = op["name"]
        .as_str()
        .ok_or("copy_drawing: Give the \"name\" of the chart or picture.")?;
    let to = op["to"].as_str();
    let to = to.ok_or("copy_drawing: Give the cell \"to\", such as \"Summary!B2\".")?;
    let file_name = source.file_name().unwrap_or_default().to_string_lossy();
    let book = read(bytes, &file_name)?;
    let sheet = super::sheets::sheet_index(&book, op["sheet"].as_str())?;
    let which = Which {
        sheet,
        name,
        nth: op["nth"].as_u64().map(|n| n as usize),
    };
    let clip = DrawingClip::read(bytes, &book, &which)
        .map_err(|e| format!("copy_drawing from {file_name}: {e}"))?;
    let sheets = book.sheets.iter().map(|s| s.name.clone()).collect();
    let clip = clip.from_file(&link_address(source, output), sheets);
    let mut pasted = json!({ "op": "paste_drawing", "at": to, "clip": clip });
    for field in ["dx", "dy"] {
        if op[field].is_number() {
            pasted[field] = op[field].clone();
        }
    }
    Ok(pasted)
}
